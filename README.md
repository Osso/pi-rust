# pi-rust

Systematic Rust port of the Pi Agent Harness.

The Rust build does not include direct Mistral, Amazon Bedrock, Azure OpenAI, or GitHub Copilot support. Models hosted by other providers, such as Mistral models on OpenRouter, remain available through those providers. See [provider scope](docs/specs/retired-direct-providers.md).

The TypeScript source oracle is pinned in [`docs/porting/source-lock.json`](docs/porting/source-lock.json). Each slice preserves representable observable behavior through source traceability, characterization tests, and differential execution against the real TypeScript implementation.

**Re-pin in progress:** the coverage paragraph and pre-repin traceability/spec proof records below are historical, not accepted parity against 4f9e6f8a4. Current per-module status and pending revalidation: [coverage matrix](docs/porting/coverage.md); [proof boundary and blockers](docs/porting/repin-infra.md).

Historical implemented coverage: coding-agent RPC JSONL framing, auth commands, config-value reference/configured-status helpers, `ParsedSkillBlock`/`parse_skill_block`, focused direct-module CLI `Mode` and `isValidThinkingLevel` values, direct-module `DEFAULT_THINKING_LEVEL`, package-exported tool-output persistence constants, package-exported `CURRENT_SESSION_VERSION`, package-visible `SourceInfo`/`createSyntheticSourceInfo` metadata construction, and coding-agent truncation constants through the direct module (only the two defaults through tools/package indexes), plus package-exported `formatSize` through direct-module, tools-index, and package-root Rust paths; coding-agent `TruncationOptions`/`TruncationResult` and truncation functions remain excluded; agent-core typed filesystem/execution, compaction and branch-summary errors, module-local `CompactionDetails`, `QueueMode`, `ToolExecutionMode`, and `ThinkingLevel` enum/literal mappings, `AgentToolExecutionContext`, `BeforeToolCallResult`, direct-module `Edit`, `AppliedEditsResult`, and `FuzzyMatchResult` records, and harness-root exports (scheduling/execution remain out of scope), `CompactionSettings`/`should_compact`, module-local `SUMMARIZATION_SYSTEM_PROMPT`, and module-local `CutPointResult`/`ContextUsageEstimate` value boundaries (not exported from the harness root or package index; context-estimation producers deferred), focused `Skill`/`PromptTemplate`/`PromptTemplateDiagnostic`/`AgentHarnessResources` values, prompt-template argument parsing/substitution/content formatting, Skill system-prompt/invocation formatting, summary marker constants, value-only `BashExecutionMessage`/`BranchSummaryMessage` contracts, compaction file-operation formatting, focused `FileKind`/`FileInfo` metadata values, image MIME/Base64 helpers, edit line-ending/BOM helpers, UTF-8/line output truncation, and binary-output sanitization.

Q3 adds the library-only `pi-orchestrator` workspace crate. Its frozen/delta IPC, storage, child-process and fake-Radius proof boundaries are recorded in [orchestrator proof](docs/porting/orchestrator-proof.md); partial branch proofs remain explicit.

## Install the Rust CLI separately (Linux)

Run `./deploy.sh /absolute/install/prefix` to build the locked release binary
from `pi-coding-agent` and install it as `<prefix>/bin/pi-rust`. The script
requires an explicit prefix. It stages the file in `<prefix>/bin` and renames
it into place. It does not install `pi`, change `PATH`, or start services.

Run `python3 -B scripts/test_deploy.py` to exercise installation and replacement
in a temporary prefix without changing the installed CLI.

## Commands

```text
./run-tests.sh focused
./run-tests.sh differential
python3 scripts/test-sandbox.py -- ./run-tests.sh oracle
cargo nextest run --workspace --all-targets
cargo fmt --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

`focused` and `differential` use Cargo and libtest to run only the surviving
fixtures from their original target lists. For merged targets, the runner lists
what libtest discovers and selects the exact tests in the requested modules.
It includes the edit fixtures moved from `pi-agent-core` into `pi-coding-agent`,
and keeps `config_value_status` and `differential_config_value_references` as
standalone binaries. Each mode requests each selected Cargo target once.
The old-only `auth_command`, `differential_auth_command`, `image`, `harness_tools`,
and `differential_harness_tools` fixtures were retired, not replaced.

Pass Cargo options before `--` and libtest options after it. A Cargo `TESTNAME`
or libtest name filters narrow the mode's selection. Use the original names or
qualify them with the module prefix shown by `--list`. For example:

```text
./run-tests.sh focused --locked -- --list
./run-tests.sh differential -- --nocapture --test-threads 1
python3 -B scripts/test_select_tests.py
```

For a single regression, run its package, target, and exact test name. `focused` is a fixed list, not a selector for changed files. For example, the Vertex Gemini 4 request check is in `pi-ai`:

```text
cargo test --locked -p pi-ai --test suite_core_2 -- --exact google_api::vertex_gemini4_sends_supported_thinking_levels_never_a_budget
```

Check that the result reports one passed test, not zero matches. Use the workspace command for full integration coverage; a focused pass is not a workspace result.

The workspace suite runs under `cargo-nextest`, which runs the ~400 test binaries
in parallel (serial `cargo test` spends ~48 min of wall time in test execution alone).
The `harness = false` targets answer nextest's `--list` through
`tests/support/custom_harness.rs`.

## Test-process isolation

Linux tests require `bubblewrap`, `iproute2`, `util-linux` (`setpriv`), Python 3,
installed `rg` and `fd` on the host PATH, and permitted unprivileged
network/mount namespaces. Missing/unsupported isolation fails closed; no unsandboxed
fallback. `.cargo/config.toml` routes compiled test binaries through
`scripts/cargo-runner.sh` and `scripts/test-sandbox.py`, including the Cargo phases
of `run-tests.sh`. Ordinary `cargo run` is deliberately unchanged: only uplifted
binaries in a profile directory or its `examples/` run directly. Every other
binary is sandboxed, so a Cargo build-dir layout change cannot bypass isolation.

Real-runner Pyrun differential coverage requires installed `pyrun-jsonl`;
fd-backed autocomplete coverage requires `fd`. Missing tools, failed probes, and
broken interpreters fail tests rather than silently skipping coverage. Standard
random devices remain usable across nested guards, including Python runtimes
that initialize hash randomization from `/dev/urandom` rather than `getrandom()`.
Run sandbox regressions with
`python3 -m unittest discover -s scripts -p test_test_sandbox.py -v`.

For a bounded CLI startup proof, use the same boundary explicitly:

```text
python3 scripts/test-sandbox.py -- /absolute/path/to/pi
cargo build --locked --target-dir target -p pi-coding-agent --bin pi
python3 scripts/test-isolation-test.py target/debug/pi
```

The launcher masks `/home/osso/.cargo/bin/claude-memory` with a child-only,
read-only controlled helper. `helper.jsonl` records actual argv/PIDs; the normal
shutdown hook still logs its start and the stub's stdout. Product hook and stats
semantics are unchanged. Host helper files are never overwritten. Each test gets
private HOME/XDG/Pi state and an allowlisted environment; homes, runtime sockets,
and host `/tmp` are hidden. Root, checkout, pinned references/Git metadata and the
optional installed Pyrun executable/venv/Python runtime are read-only. The guard
also binds the resolved installed `rg` and `fd` executables read-only and adds their parents
to the private PATH; it does not expose the parent's other tools or user config.
Only private
state, namespace-local `/tmp`, and an inherited private `TMPDIR` are writable.
The latter survives nested
guards so parent fixture paths and sockets remain valid. Set `PI_TEST_SANDBOX_DIR`
to a dedicated proof directory to retain state/logs there; otherwise a fresh
`pi-test-*` directory is retained under TMPDIR. Remove retained directories after
collecting proof.

Oracles run on the host `node` unless `PI_TEST_NODE_DIR` names a Node
distribution root; the guard then binds it read-only and puts its `bin` first on
the private PATH. Acceptance runs use the Node version pinned by
`docs/porting/node-execve-source-lock.json` (v26.11.1): host Node 26.13 links libuv
1.53, whose `posix_spawn` drops the ENOEXEC `/bin/sh` fallback that frozen spawn
behavior (e.g. `session_delete`) depends on.

The runner does not force `PI_OFFLINE`: network containment must not bypass
injected fetch/npm/git fixtures. Tests requiring application offline semantics
set it explicitly; an explicitly supplied `PI_OFFLINE` is preserved. CLI startup
fixtures use offline mode; version/telemetry tests use injected fetches instead.

Every protected process gets new user/network namespaces with loopback enabled
but no external interface/route. NET_ADMIN is retained only within those child
namespaces to bring up their loopback, then dropped before executing tests;
host interfaces are unchanged. After loopback bootstrap and capability dropping,
a nested user/mount namespace creates private `/dev` and devpts/ptmx; no host
PTY allocator or device permissions are changed. Local HTTP/oracle fixtures, PTY descriptors, process
groups and parent watchdogs remain usable. The bounded regression uses an outer
namespace with a forbidden fake at the absolute helper path, real default Pi
startup/double-Ctrl+C shutdown, and real loopback HTTP across nested guards.
Build the CLI in this checkout so its executable remains visible inside the guard.
Empty startup does not index a transcript; a second PTY resumes a private fixture
and verifies the exact shutdown hook arguments. A separate nested-runner probe
allocates a private PTY, checks dropped capabilities, helper masking and denied
external routes without inheriting the startup probe's private devices. It
never uses the installed helper, even against the old runner.

For protected integration, run the oracle phase as shown above, then invoke Cargo outside the runtime guard; its compiled tests enter the mandatory Cargo runner. Oracle configs/dynamic fixtures use private `TMPDIR`, not writable checkout paths. `run-tests.sh all` remains an unwrapped composite entrypoint, not a supported way to run Cargo inside this guard.

**Boundary:** this is test automation, not a general hostile-code sandbox. Other
absolute executables are not individually masked; system files outside hidden
homes/runtime/temp remain readable. Direct test-binary, direct Pi/TS invocation,
and the standalone Node/typecheck phases of `run-tests.sh` do not enter the Cargo
runner; explicitly use `test-sandbox.py` when they may start default Pi. No claim
of whole-host-tool isolation or full-suite compatibility follows from this bounded
regression. Fixture services must be started inside the protected process, not on
host loopback. Build/reference preparation stays outside this runtime guard.

Oracle gate boundary, regression commands, and pinned-source blockers:
[oracle gate](docs/porting/oracle-gate.md).

Old-only protocol/client/server, SQLite session backend, evals, and coding-agent client modules were removed for the frozen re-pin; [removal inventory](docs/porting/removed-rust-sources.json).

Status: pre-alpha. No complete Pi-compatible executable exists yet.
