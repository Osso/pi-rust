# pi-rust

Systematic Rust port of the Pi Agent Harness.

The Rust build does not include direct Mistral, Amazon Bedrock, Azure OpenAI, or GitHub Copilot support. Models hosted by other providers, such as Mistral models on OpenRouter, remain available through those providers. See [provider scope](docs/specs/retired-direct-providers.md).

The TypeScript reference implementation was retired on December 5, 2026. Rust behavior is tested directly. Historical porting records remain in [docs/porting](docs/porting/coverage.md).

## Install the Rust CLI separately (Linux)

Run `./deploy.sh /absolute/install/prefix` to build the locked release binary
from `pi-coding-agent` and install it as `<prefix>/bin/pi-rust`. The script
requires an explicit prefix. It stages the file in `<prefix>/bin` and renames
it into place. It does not install `pi`, change `PATH`, or start services.

Run `python3 -B scripts/test_deploy.py` to exercise installation and replacement
in a temporary prefix without changing the installed CLI.

## Resume a broker deployment wait

If a `pi-server` restart interrupts the wait, rerun the command printed by the
original submission. Replace `REV` below with the full 40-character revision
printed by that submission, not the current `HEAD`.

| Command | Receipt |
| --- | --- |
| `./deploy.sh --broker --wait REV` | `$HOME/.deploy/result.json` |
| `./deploy.sh --broker-aso --wait REV` | `$HOME/.deploy-aso/result.json` |

These commands do not rebuild or resubmit. A missing receipt is normal while
the deployment is pending: the command polls for it and exits successfully only
if the receipt reports `deployed` for the exact requested revision.

## Install the Rust CLI in the existing macOS layout

Run `./deploy.sh /absolute/install/prefix` to build the locked release binary
for an existing Mac Terminal and launchd setup. The script stages the binary
in `<prefix>/share/pi` and atomically renames it to `<prefix>/share/pi/pi`.
It leaves the existing `<prefix>/bin/pi` symlink unchanged, does not create it
if it is missing, and does not modify or restart services.

Verified on macOS 2026-12-30 (`b45dc3988`): build, launchd service, health and hub link. A Claude answer and Terminal use are not tested yet.

## Commands

```text
./run-tests.sh
./run-tests.sh focused
cargo nextest run --workspace --all-targets
cargo fmt --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

`./run-tests.sh` defaults to `all`. It runs `cargo nextest run --workspace --all-targets`
and passes through arguments after `all`, for example `./run-tests.sh all --locked`.
With `--partition slice:N/8` as the last argument, as in CI, it runs part N of eight through
`scripts/ci_test_part.py`, which builds only the test programs of that part.
Unless `PI_TEST_SANDBOX_DIR` is set to a nonempty path, it first removes
`pi-test-*` directories older than one day under `TMPDIR` (`/tmp` when `TMPDIR` is unset or empty).

`focused` uses Cargo and libtest to run selected native regression tests.

Pass Cargo options before `--` and libtest options after it. A Cargo `TESTNAME`
or libtest name filters narrow the mode's selection. Use the original names or
qualify them with the module prefix shown by `--list`. For example:

```text
./run-tests.sh focused --locked -- --list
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
`crates/pi-coding-agent/tests/support/custom_harness.rs`.

## Test-process isolation

Linux tests require `bubblewrap`, `iproute2`, `util-linux` (`setpriv`), Python 3,
installed `rg` and `fd` on the host PATH, and permitted unprivileged
network/mount namespaces. Missing/unsupported isolation fails closed; no unsandboxed
fallback. `.cargo/config.toml` routes compiled test binaries through
`scripts/cargo-runner.sh` and `scripts/test-sandbox.py`, including the Cargo phases
of `run-tests.sh`. Ordinary `cargo run` is deliberately unchanged: only uplifted
binaries in a profile directory or its `examples/` run directly. Every other
binary is sandboxed, so a Cargo build-dir layout change cannot bypass isolation.

To rerun one test without rebuilding, use `scripts/cargo-runner.sh /absolute/path/to/test-binary --exact module::test_name`. Running the binary directly skips isolation and can make daemon fixtures fail with `Pi server control is off for this process`.

Real-runner Pyrun coverage requires installed `pyrun-jsonl`;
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

The launcher masks `/usr/local/bin/claude-memory` with a child-only,
read-only controlled helper. `helper.jsonl` records actual argv/PIDs; the normal
shutdown hook still logs its start and the stub's stdout. Product hook and stats
semantics are unchanged. Host helper files are never overwritten. Each test gets
private HOME/XDG/Pi state and an allowlisted environment; homes, runtime sockets,
and host `/tmp` are hidden. Root, checkout and Git metadata and the
optional installed Pyrun launcher, virtual environment, and Python runtime are
read-only. If the launcher symlink stays visible (for example,
`/opt/pi-tools/bin/pyrun-jsonl`), the guard binds its resolved target, not the
symlink. If the launcher path is masked, the guard makes the launcher available
at its original PATH location. The guard also binds the resolved installed `rg`
and `fd` executables read-only and adds their parents
to the private PATH; it does not expose the parent's other tools or user config.
Only private
state, namespace-local `/tmp`, and an inherited private `TMPDIR` are writable.
The latter survives nested
guards so parent fixture paths and sockets remain valid. Set `PI_TEST_SANDBOX_DIR`
to a dedicated directory for a single test process. Do not share it between tests:
they would write to the same state and logs. To retain evidence across automatic
runs, keep this directory outside the `pi-test-*` cleanup pattern. Without an
explicit directory, the guard creates `pi-test-*` under `TMPDIR` (`/tmp` when `TMPDIR` is unset or empty).
It keeps the directory on failure
and tries to remove it on success. Cleanup errors are logged and do not fail the test.
Remove retained directories after collecting proof. With an automatic directory,
the guard stops its bwrap test if the runner exits without signaling the guard.

The runner does not force `PI_OFFLINE`: network containment must not bypass
injected fetch/npm/git fixtures. Tests requiring application offline semantics
set it explicitly; an explicitly supplied `PI_OFFLINE` is preserved. CLI startup
fixtures use offline mode; version/telemetry tests use injected fetches instead.

Every protected process gets new user/network namespaces with loopback enabled
but no external interface/route. NET_ADMIN is retained only within those child
namespaces to bring up their loopback, then dropped before executing tests;
host interfaces are unchanged. After loopback bootstrap and capability dropping,
a nested user/mount namespace creates private `/dev` and devpts/ptmx; no host
PTY allocator or device permissions are changed. Local HTTP fixtures, PTY descriptors, process
groups and parent watchdogs remain usable. The bounded regression uses an outer
namespace with a forbidden fake at the absolute helper path, real default Pi
startup/double-Ctrl+C shutdown, and real loopback HTTP across nested guards.
Build the CLI in this checkout so its executable remains visible inside the guard.
Empty startup does not index a transcript; a second PTY resumes a private fixture
and verifies the exact shutdown hook arguments. A separate nested-runner probe
allocates a private PTY, checks dropped capabilities, helper masking and denied
external routes without inheriting the startup probe's private devices. It
never uses the installed helper, even against the old runner.

**Boundary:** this is test automation, not a general hostile-code sandbox. Other
absolute executables are not individually masked; system files outside hidden
homes/runtime/temp remain readable. Direct test-binary and direct Pi invocation do not enter the Cargo
runner; explicitly use `test-sandbox.py` when they may start default Pi. No claim
of whole-host-tool isolation or full-suite compatibility follows from this bounded
regression. Fixture services must be started inside the protected process, not on
host loopback. Build preparation stays outside this runtime guard.

Old-only protocol/client/server, SQLite session backend, evals, and coding-agent client modules were removed for the frozen re-pin; [removal inventory](docs/porting/removed-rust-sources.json).
