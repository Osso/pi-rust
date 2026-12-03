# `osso` / `agent-server`: Rust service and CLI

Verified 2026-12-03. Source `acddd208310b5de7b43c2e076eb91d5848d88044`; installed with `./deploy.sh /home/osso/.local`. The prior release was kept for rollback. This receipt supersedes the [earlier Bug Hunt deployment](bug-hunt-tui-runbook.md) for current service ownership; it does not certify `aso` or Allison.

| Check | Observed result |
| --- | --- |
| Release identity | `target/release/pi` and `~/.local/bin/pi-rust` SHA-256 `786e40bd123e56506cacd400bae174d7e9987a257f63809311447eef34e3d4b7`. `~/.local/bin/pi` resolves to the installed Rust executable; `--version` printed `1.0.0`. |
| Server and workers | Rust server PID `422532`. The independent activation unit checked `/proc` executable identity, then each of the seven original session IDs, working directories, transcript paths, distinct new runtime IDs, and observer attach / `get_state` / detach. Receipt: `/var/tmp/osso/pi-server-bughunt-cutover/reload-acddd2083.log`. |
| Live harness | The restored coordinator called `pyrun_eval`, wrote and edited a disposable file through the registered tools, read the result, and checked exact bytes. The resident Supervisor returned `SUP-RUST-7E29` unchanged to `ask_supervisor`. |
| Workspace | Formatting, strict all-target/all-feature Clippy, sandboxed oracle and source inventory passed. `cargo nextest run --workspace --all-targets --no-fail-fast --test-threads 12`: 8,599 passed, 189 skipped. Logs: `target/gate-acddd2083-{clippy,oracle,nextest}.log`. |
| External Sketchy | [Separate disposable test against installed wrapper bytes](sketchy-comparison-proof.md). Not a live browser or installed `agent-server` extension-profile test. |
