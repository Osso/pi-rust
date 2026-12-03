# Pi Bug Hunt: temporary Rust TUI on agent-server

Live cutover verified for UUID `8b16b6e4-5ae8-4dc0-96bc-cfb9ea75bde7`: the previous server worker exited, the installed Rust release started as an external terminal, and the same session returned `amber-bridge-367d` from its TypeScript history with the fresh mailbox nonce `CUTOVER-419`. All four native add-ons loaded from their normal paths. The shared TypeScript `pi-server.service` retained PID `2035315`, and the default `pi` still resolved to `~/.local/share/pi/pi`. Only Pi Bug Hunt changed runtime. Do not start a second daemon: a separate socket does not isolate the shared restore manifest.

## Evidence and acceptance

| Capability | Evidence | Limit |
|---|---|---|
| Resume the same TS history with Rust | `f6628c643`, `rpc_persisted_branch::typescript_branch_resumes_in_real_rpc_without_inference` | Disposable TS-created branches in real Rust RPC; not the live transcript or TUI. |
| Project prompt URL widget, redraw counter, token throughput, and tracker watcher | `3ace6cf17`, `b1c7661bf`, `566ac9f5a`, `aeae9645e`; [widget](traceability/prompt-url-widget.md), [TPS](traceability/local-tps.md), [watcher](traceability/lt-watch.md) | Native ports; individual tests do not prove live integration. |
| All four add-ons selected with the normal extension set | `788136dae`, `bug_hunt_addons_load_together_with_the_normal_extension_set` | Startup fixture, not a live session. |
| Safe ownership transfer | Read-only installed TS server inspection on 2026-12-02: `stop_session` checks the runtime instance, removes the worker from the restore list and waits for exit without deleting the transcript. See installed `~/.local/share/pi/docs/server.md` and [server contract](../specs/server.md). | Live handoff verified by the matching history marker and a two-way mailbox exchange; rollback is a procedure, not a claimed live test. |

The four add-ons are ported normally: `prompt-url-widget.ts`, `redraws.ts`, `tps.ts`, and `lt-watch.ts`. Use their normal configured paths and native registrations. Do not disable extensions or substitute a reduced extension set. Before transfer, verify the candidate binary includes the listed commits and passes the relevant tests. After transfer, check the same UUID, normal extension startup, TUI operation, and ownership before sending ordinary work. Record actual results and any failure separately; source inspection and disposable tests alone do not establish a live cutover.

## 1. Prepare on agent-server

Use one shell as `osso`. Keep Bug Hunt idle, with no active child agents. Do not open, resume, or send work to it from another client during transfer. There must be only one transcript writer; the server-to-terminal transfer is not atomic.

```sh
id=8b16b6e4-5ae8-4dc0-96bc-cfb9ea75bde7
cwd=/home/osso/Repos/pi
rust="$HOME/.local/libexec/pi-rust/pi"  # installed Rust binary, argv[0] recognized by the TS server
unit=pi-bughunt-8b16b6e4.service
sock="$XDG_RUNTIME_DIR/pi-bughunt-8b16b6e4.sock"
file="$HOME/.config/pi/agent/sessions/--home-osso-Repos-pi--/2026-11-20T09-06-46-575Z_$id.jsonl"
```

Confirm these paths against current server state. Use the existing TS server's local management protocol to select only this UUID, not the session name. The helper below checks host, path, cwd, ownership, idle state, and current runtime instance before a stop. It does not print transcript content.

```sh
bughunt_ctl() {
  python3 - "$1" "$id" "$cwd" "$file" <<'PY'
import json, os, socket, sys
op, sid, cwd, path = sys.argv[1:]
def require(ok, msg):
    if not ok:
        raise SystemExit(msg)

s = socket.socket(socket.AF_UNIX)
s.settimeout(120)
s.connect(os.environ["XDG_RUNTIME_DIR"] + "/pi/server.sock")
r = s.makefile("rb")

def rpc(cmd, **fields):
    s.sendall((json.dumps(dict(id=cmd, type=cmd, **fields)) + "\n").encode())
    for line in r:
        v = json.loads(line)
        if v.get("type") == "response" and v.get("id") == cmd:
            require(v.get("success") is True, str(v.get("error")))
            return v["data"]
    raise SystemExit("Server disconnected; inspect ownership before retrying.")

host = "agent-server"
require(rpc("hello", version=1)["hostId"] == host, "Wrong server")
rows = [v for v in rpc("list_sessions", hostId=host)["sessions"]
        if v["sessionId"] == sid]
require(len(rows) == 1, "Missing or ambiguous session")
v = rows[0]
def same(v):
    return (v.get("sessionId"), v.get("cwd"), v.get("sessionPath")) == (sid, cwd, path)
require(same(v), "Session path or cwd changed; do not proceed")
if op == "stop":
    require(v["owner"] == "server" and v["attachment"] == "rpc"
            and v.get("turn", {}).get("busy") is False and not v.get("agents"),
            "Worker is not idle and server-owned, or still has active agents")
    v = rpc("stop_session", sessionId=sid,
            runtimeInstanceId=v["runtimeInstanceId"])["session"]
    require(same(v) and v["status"] == "ended", "Stop not confirmed")
elif op == "restore":
    require(v["status"] == "ended", "A writer still exists; do not resume")
    v = rpc("start_session", cwd=cwd, resumeSessionId=sid)["session"]
    require(same(v) and v["owner"] == "server" and v["attachment"] == "rpc",
            "Server ownership not confirmed")
elif op != "status":
    raise SystemExit("Expected status, stop, or restore")
print(sid, v["status"], v["owner"], v["attachment"], v.get("turn", {}))
PY
}
bughunt_ctl status
```

## 2. Transfer ownership

Stop only the old worker through the existing management service, then start a transient user systemd service with a private tmux socket. The candidate must already exist and pass the checks above.

```sh
test -x "$rust" && test -s "$file" && test -d "$cwd" &&
test ! -e "$sock" &&
test "$(systemctl --user show "$unit" -p LoadState --value)" = not-found &&
bughunt_ctl stop &&
systemd-run --user --collect --unit="$unit" --service-type=exec \
  --property=ExitType=cgroup --property=Restart=no --working-directory="$cwd" \
  /usr/bin/tmux -f /dev/null -S "$sock" new-session -d -s bughunt \
  -c "$cwd" "$rust" --session "$file"
```

`ExitType=cgroup` retains supervision after the tmux launcher exits. If startup fails after the stop, inspect ownership and use rollback. Do not launch another copy.

## 3. Attach and detach

From the workstation:

```sh
ssh -t agent-server 'tmux -S "$XDG_RUNTIME_DIR/pi-bughunt-8b16b6e4.sock" attach-session -t bughunt'
```

Use `/session` to confirm UUID `8b16b6e4-5ae8-4dc0-96bc-cfb9ea75bde7`. On the management shell, `bughunt_ctl status` must report `external terminal`, not `server rpc`. Confirm normal add-on behavior and that the shared TS daemon and default executable did not change. Only then send normal work.

Detach with **Ctrl+b**, then **d**. Detaching keeps Rust running. Use the same SSH command to reattach; do not start another Pi process.

## 4. Roll back

When Bug Hunt is idle with no active child agents, use `/quit` inside the Rust TUI. Confirm that the temporary service and socket are gone, and that no Rust writer remains. Then restore ownership through the existing TS daemon:

```sh
if systemctl --user is-active --quiet "$unit" || test -S "$sock"; then
  printf '%s\n' 'Temporary owner has not exited; do not restore yet.'
else
  bughunt_ctl restore
fi
```

Confirm the same UUID with `server rpc`. If any management command times out, inspect current ownership before retrying. A timeout does not prove that a request failed. Rollback transfers ownership of the **current** transcript; it does not restore older history. Never delete or edit the session JSONL, reset the shared control database, edit the restore manifest, kill an unverified PID, or restart the shared TS daemon to perform this transfer.
