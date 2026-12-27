# Windows service

`pi server --windows-service <user> <log-file>` runs as a LocalSystem Windows service and keeps
`pi server` running as the local account `<user>`. It replaces a logon scheduled task: the server
restarts after crashes, runs while nobody is logged on, and GUI programs that tools start appear
on the user's desktop while the user is logged on (user decision 2026-12-15). Source:
`crates/pi-coding-agent/src/cli/windows_service.rs` (policy) and
`crates/pi-coding-agent/src/cli/windows_service/system.rs` (Win32).

## What it must do

### Where the server runs
- [x] While `<user>` owns the active console session, the server runs in that session with the
  session user's token and the `winsta0\default` desktop, so GUI programs that tools start are
  visible to the user.
- [x] While `<user>` does not own the console (nobody logged on, logon screen, another user), the
  server runs as `<user>` in session 0 through an S4U logon. No password is stored. GUI programs
  started then are not visible to anyone.
- [x] An S4U logon starts the user's processes in session 0 with the user's profile and
  environment.
- [x] When the console owner changes (logon, logoff), the service stops the running server and
  starts it in the new place at once. In-flight tool calls and sessions of the stopped server are
  cut at that switch; the new server reopens owned sessions as after any server restart.
- [ ] Logoff and reboot behaviour on the installed service (switch to session 0 and back) is not
  proven live; it would log the user off.

### Restart
- [x] When the server exits, the service restarts it after 1 s, doubling the delay for each quick
  exit up to 60 s. A server that ran 60 s or more restarts after 1 s again.
- [ ] A failed launch counts as a quick exit.
- [x] Stopping the server ends its whole process tree (job object), including tool processes and
  the hub link `ssh`. The job also ends when the service process dies.
- [x] Service stop and system shutdown stop the server.

### Environment
- [x] The server gets the user's default environment plus every `PI_*` variable of the service
  (the service's registry `Environment` value). A service variable replaces a user variable whose
  name differs only in case. No other service variable reaches the server.
- [x] The server's working directory is the user's profile; stdout and stderr append to
  `<log-file>`, together with the service's own `pi service:` lines.

### Arguments
- [x] `pi server --windows-service` takes exactly a non-empty user and log file; anything else
  prints `Usage: pi server --windows-service <user> <log-file>` and exits 1.
- [ ] Started outside the Service Control Manager, the command fails with the
  `StartServiceCtrlDispatcherW` error.

### Privileges
- Tools never run as LocalSystem. In the console session the server has the session's
  UAC-filtered token (medium integrity on an administrator account). An S4U batch logon is not
  UAC-filtered: an administrator account keeps full rights in session 0. A restricted copy of
  that token cannot start processes on the session 0 window station (`STATUS_DLL_INIT_FAILED`),
  so none is used.

### Installed files
- [ ] The service runs `C:\Program Files\PiServer\pi.exe`; `pi.exe.rollback` is beside it. Only
  administrators and SYSTEM can write there: the service runs the file as LocalSystem, so an
  account that can replace it can become SYSTEM (user decision 2026-12-27).
- [ ] `C:\Program Files\PiServer\logs` holds `server.log` and `update.log`. The user can only read
  them; other accounts have no access.
- Limit: while nobody is logged on, tools run with the full rights of an administrator account
  (see Privileges) and can change these files.

## Installation (alessio-desktop)

The service was installed as below. The next update moves it to `C:\Program Files\PiServer`.

```powershell
$root = 'C:\Users\adeia\Projects\pi-native-worker'
New-Service -Name PiServer -StartupType Automatic -BinaryPathName `
  "`"$root\install\bin\pi.exe`" server --windows-service adeia `"$root\link\server.log`""
Set-ItemProperty HKLM:\SYSTEM\CurrentControlSet\Services\PiServer -Name Environment -Type MultiString `
  -Value "PI_CODING_AGENT_DIR=$root\link\agent", "PI_CODING_AGENT_STATE_DIR=$root\link\state"
sc.exe failure PiServer reset= 86400 actions= restart/5000/restart/5000/restart/30000
icacls "$root\link\server.log" /grant "NT AUTHORITY\SYSTEM:(M)"   # link\ is private to adeia
Start-Service PiServer
```

## Update (alessio-desktop)

`deploy.sh --broker` and `--broker-aso` do not reach this machine. Update it after a deploy that
changes the server protocol or the tools, or when a client needs a new `hello` feature. Allison's
pi server on agent-server is also outside those deploys: tell Maintenance when it needs the build.

1. Do not build or restart the service while `Wow.exe` runs.
2. Build the pushed master as the user, in Git Bash (`bash` tool with `host: alessio-desktop`):

   ```sh
   cd /c/Users/adeia/Projects/pi-native-worker/src
   git fetch origin master && git checkout -B master origin/master
   export CARGO_HOME=C:/Users/adeia/Projects/pi-native-worker/cargo CARGO_NET_GIT_FETCH_WITH_CLI=true
   nice -n 19 cargo build --locked --release --target-dir ../target -p pi-coding-agent --bin pi
   cp ../target/release/pi.exe ../install/bin/pi.exe.new
   ```

3. Run `scripts/update-windows-service.ps1 -ExpectedSha256 <hash of pi.exe.new>` elevated. Tools
   cannot stop the service while the user is logged on (`OpenService FAILED 5: Access is denied`);
   the user must accept the UAC prompt:

   ```powershell
   Start-Process powershell.exe -Verb RunAs -Wait -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File "<script>" -ExpectedSha256 <hash>'
   ```

   Stopping the service ends every process of the server, so the script starts a one-time SYSTEM
   task that does the work and removes itself. The task copies the staged file into the protected
   directory and checks the hash of the copy. It refuses a wrong hash and a running `Wow.exe`
   before it stops the service. It keeps the old file as `pi.exe.rollback` and points the service
   to the new file. When a step fails or the new server does not stay running, it restores the old
   file and service path and starts the service. The first move leaves the old file in
   `install\bin`; it is the rollback copy until the next update.
4. Read the last line of `C:\Program Files\PiServer\logs\update.log` (`RESULT updated`), then run
   `pi.exe server health` and check the `hello` features.

A second server for a test needs its own `LOCALAPPDATA`: the pipe name comes from it. With only
`PI_CODING_AGENT_DIR` changed, clients reach the installed server.

## How it works

- [docs/wiki/systems/windows-service.md](../wiki/systems/windows-service.md) (stub)
- [Standalone worker](standalone-worker.md), [server](server.md)

## Implementation inventory

- `crates/pi-coding-agent/src/cli/windows_service.rs` — argument parsing, target choice, restart
  policy, environment merge and block encoding.
- `crates/pi-coding-agent/src/cli/windows_service/system.rs` — service dispatcher and control
  handler, console-session and S4U tokens, user environment, job-object process launch.
- `crates/pi-coding-agent/src/bin/pi.rs` — dispatches `server --windows-service` before the
  async runtime starts.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/windows_service_policy.rs` — arguments, target choice, restart
  delays, switch without delay, environment merge, environment blocks (all platforms).
- `crates/pi-coding-agent/tests/windows_service.rs` — Windows: launch with environment, working
  directory and appended log, whole-tree termination; ignored S4U test run from a SYSTEM
  scheduled task (`PI_S4U_TEST_USER=adeia`, `--include-ignored`).
- `scripts/test-update-windows-service.ps1` — Windows, no elevation: the update task with a fake
  service (success, wrong hash, running game, refused stop, refused start, refused path change,
  crashing server, first move out of the user directory) and the access rights of the log directory.
- Live proof on alessio-desktop (2026-12-15): console-session launch, GUI program in session 1,
  `Restart-Service`, restart after killing the server.

## Known gaps (current cycle)

- [ ] Live logoff/reboot proof of the session 0 fallback with the real server.

## Out of scope

- Installing or removing the service from `pi` itself: the PowerShell above is the contract.
- Multiple users: one service instance serves one account.
