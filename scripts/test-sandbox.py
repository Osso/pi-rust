#!/usr/bin/python3
"""Linux test-process boundary, not a product runtime or hostile-code sandbox.

Usage: python3 scripts/test-sandbox.py -- COMMAND [ARG ...]
PI_TEST_SANDBOX_DIR selects an explicit private writable proof directory.
PI_TEST_NODE_DIR selects a Node distribution root (containing bin/node) that
tests use instead of the host node.
Otherwise state/logs live in a fresh pi-test-* directory under TMPDIR, which is
removed when the test exits 0 and kept for inspection when it fails.
"""

import json
import os
import resource
from pathlib import Path
import select
import shutil
import signal
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
MAX_FILE_BYTES = 2 * 1024**3
GOLDEN_BLESS_ENV = "PI_BLESS_MODE_GOLDENS"
GOLDEN_DIRECTORY = ROOT / "crates/pi-coding-agent/tests/fixtures/modes"
# Set for every guarded process. A guard that sees it is nested and shares its
# parent's private TMPDIR; the outermost guard never exposes the host TMPDIR.
NESTED_MARKER = "PI_TEST_GUARD_NESTED"
HELPER = "/usr/local/bin/claude-memory"


def bind(arguments, source, writable=False):
    source = Path(source).absolute()
    arguments.extend(["--bind" if writable else "--ro-bind", str(source), str(source)])


def pyrun_inputs():
    # Console scripts are regular files; their shebang, not the launcher path,
    # identifies the venv and standalone Python runtime that must be visible.
    executable = shutil.which("pyrun-jsonl")
    if not executable:
        return
    executable = Path(executable).absolute()
    # In a masked home, recreate the launcher at its PATH location. Where the
    # link survives the root bind, bubblewrap must mount its target instead.
    masked = executable.parts[1] in {"home", "root", "tmp", "run"} and not executable.is_relative_to(ROOT)
    yield executable if masked else executable.resolve()
    shebang = executable.read_text().splitlines()[0]
    if not shebang.startswith("#!"):
        raise RuntimeError("pyrun-jsonl must name its interpreter")
    interpreter = Path(shebang.removeprefix("#!").strip())
    if not interpreter.is_absolute():
        raise RuntimeError("pyrun-jsonl must name an absolute interpreter")
    yield interpreter.parent.parent
    if interpreter.is_symlink():
        target = interpreter.readlink()
        if target.is_absolute():
            yield target.parent.parent
    yield interpreter.resolve().parent.parent


def find_required_test_tools():
    tools = []
    for name in ["rg", "fd"]:
        executable = shutil.which(name)
        if not executable:
            raise RuntimeError(f"test isolation requires installed {name} on the host PATH")
        tools.append(Path(executable).absolute())
    return tools


def selected_node_directory():
    value = os.environ.get("PI_TEST_NODE_DIR")
    if not value:
        return None
    directory = Path(value).absolute()
    if not (directory / "bin/node").is_file():
        raise RuntimeError(f"PI_TEST_NODE_DIR has no bin/node: {directory}")
    return directory


def private_environment(state, test_tools, node_directory=None):
    tool_directories = [str(tool.parent) for tool in test_tools]
    node_entries = [str(node_directory / "bin")] if node_directory else []
    path_entries = [*node_entries, *tool_directories, "/usr/bin", "/bin"]
    if runner := shutil.which("pyrun-jsonl"):
        path_entries.append(str(Path(runner).absolute().parent))
    environment = {
        "PATH": os.pathsep.join(path_entries),
        "HOME": str(state / "home"),
        "XDG_CONFIG_HOME": str(state / "config"),
        "XDG_STATE_HOME": str(state / "state"),
        "XDG_CACHE_HOME": str(state / "cache"),
        "XDG_RUNTIME_DIR": str(state / "run"),
        "TMPDIR": str(state / "tmp"),
        "PI_CODING_AGENT_DIR": str(state / "agent"),
        "PI_CODING_AGENT_STATE_DIR": str(state / "state/pi"),
        "CARGO_NET_OFFLINE": "true",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "PYTHONDONTWRITEBYTECODE": "1",
        # Fixed terminal identity: Rust and TS oracles derive color mode from it, so a host
        # without COLORTERM must not change frozen render comparisons.
        "TERM": "xterm-256color",
        "COLORTERM": "truecolor",
    }
    for key in [
        "LANG",
        "LC_ALL",
        "NO_COLOR",
        "RUST_BACKTRACE",
        "RUST_TEST_THREADS",
        "PI_OFFLINE",
        "PI_TEST_NODE_DIR",
        "CARGO_MANIFEST_DIR",
        "CARGO_TARGET_DIR",
        "LLVM_PROFILE_FILE",
        GOLDEN_BLESS_ENV,
    ]:
        if key in os.environ:
            environment[key] = os.environ[key]
    for key in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
        "TMPDIR",
        "PI_CODING_AGENT_DIR",
        "PI_CODING_AGENT_STATE_DIR",
    ]:
        Path(environment[key]).mkdir(parents=True, exist_ok=True)
    (state / "agent/auth.json").write_text("{}")
    return environment


def enter(command):
    # This runs only after bwrap created a fresh network namespace. No host
    # interface changes; no veth/default route. Local HTTP fixtures need lo up.
    subprocess.run(["/usr/bin/ip", "link", "set", "lo", "up"], check=True)
    # Create devpts only AFTER configuring the network namespace: --dev creates
    # another user namespace whose NET_ADMIN cannot configure the earlier netns.
    devices = [
        "/usr/bin/bwrap", "--die-with-parent", "--unshare-user",
        "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
    ]
    # /tmp is already the outer guard's private tmpfs. Keep it writable for
    # env-cleared probe children that use the platform temp directory directly.
    bind(devices, "/tmp", writable=True)
    # A test that writes a file without end must fail itself, not fill the session's memory:
    # the state directory is usually on a tmpfs.
    resource.setrlimit(resource.RLIMIT_FSIZE, (MAX_FILE_BYTES, MAX_FILE_BYTES))
    state = Path(os.environ["PI_CODING_AGENT_DIR"]).parent
    for writable in dict.fromkeys([state, Path(os.environ["TMPDIR"])]):
        bind(devices, writable, writable=True)
    if GOLDEN_BLESS_ENV in os.environ:
        bind(devices, GOLDEN_DIRECTORY, writable=True)
    # Drop bootstrap capabilities before the device namespace and test process.
    os.execvpe(
        "/usr/bin/setpriv",
        [
            "setpriv",
            "--inh-caps=-net_admin",
            "--ambient-caps=-net_admin",
            "--",
            *devices,
            "--",
            *command,
        ],
        os.environ,
    )


def launch(command):
    runner_pid = os.getppid()
    if not shutil.which("bwrap"):
        raise RuntimeError(
            "test isolation requires bubblewrap; no unsandboxed fallback"
        )
    parent_tmp = Path(os.environ.get("TMPDIR") or "/tmp").absolute()
    nested = NESTED_MARKER in os.environ
    selected = os.environ.get("PI_TEST_SANDBOX_DIR")
    state = (
        Path(selected).absolute()
        if selected
        else Path(tempfile.mkdtemp(prefix="pi-test-", dir=parent_tmp))
    )
    state.mkdir(parents=True, exist_ok=True)
    if state in [Path("/"), Path("/tmp"), Path.home()]:
        raise RuntimeError("PI_TEST_SANDBOX_DIR must be a private test directory")
    test_tools = find_required_test_tools()
    node_directory = selected_node_directory()
    environment = private_environment(state, test_tools, node_directory)
    if selected:
        environment["PI_TEST_SANDBOX_DIR"] = str(state)
    environment[NESTED_MARKER] = "1"
    if nested:
        environment["TMPDIR"] = str(parent_tmp)
    helper = state / "claude-memory-stub"
    helper.write_text(
        "#!/usr/bin/python3\nimport json, os, sys\n"
        f"with open({str(state / 'helper.jsonl')!r}, 'a') as log:\n"
        "    log.write(json.dumps({'argv': sys.argv[1:], 'pid': os.getpid()}) + '\\n')\n"
        "print('test helper: invocation recorded')\n"
    )
    helper.chmod(0o755)
    arguments = [
        "/usr/bin/bwrap",
        "--die-with-parent",
        "--unshare-user",
        "--unshare-net",
        "--unshare-cgroup",
        "--cap-add",
        "CAP_NET_ADMIN",
        "--ro-bind",
        "/",
        "/",
        "--tmpfs",
        "/home",
        # Mount point of the project worker tests; a checkout elsewhere does not create it.
        "--dir",
        "/home/osso",
        "--tmpfs",
        "/run",
        "--tmpfs",
        "/tmp",
        # Bootstrap devices only; enter() replaces these with private devpts
        # after enabling loopback and dropping the bootstrap capabilities.
        "--dev-bind",
        "/dev/pts",
        "/dev/pts",
        "--dev-bind",
        "/dev/null",
        "/dev/null",
        # --ro-bind / / makes inherited devices nodev. Preserve the standard
        # devices here so the inner --dev can bind usable device mounts.
        "--dev-bind",
        "/dev/zero",
        "/dev/zero",
        "--dev-bind",
        "/dev/full",
        "/dev/full",
        "--dev-bind",
        "/dev/random",
        "/dev/random",
        "--dev-bind",
        "/dev/urandom",
        "/dev/urandom",
        "--dev-bind",
        "/dev/tty",
        "/dev/tty",
        "--proc",
        "/proc",
    ]
    # Managed project sandboxes have no /root mount point and a read-only /.
    if Path("/root").exists():
        arguments += ["--tmpfs", "/root"]
    node_inputs = [node_directory] if node_directory else []
    # An absolute CARGO_TARGET_DIR may sit outside the checkout (for example a
    # verifier worktree sharing the main checkout's target/verify) and holds the
    # test binaries; /home is a tmpfs, so bind it like the checkout. Cargo resolves
    # a relative one from the workspace, which ROOT already covers, while this
    # runner's cwd is the crate directory.
    target_dir = os.environ.get("CARGO_TARGET_DIR", "")
    target_inputs = [target_dir] if os.path.isabs(target_dir) else []
    for source in dict.fromkeys([ROOT, *pyrun_inputs(), *test_tools, *node_inputs, *target_inputs]):
        bind(arguments, source)
    # Parent-created literal fixture files and sockets must survive nested guards.
    # Never expose the host's TMPDIR; the initial guard supplies private TMPDIR.
    if nested:
        bind(arguments, parent_tmp, writable=True)
    bind(arguments, state, writable=True)
    # Blessing rewrites checked-in wire goldens; only then is their directory writable.
    if GOLDEN_BLESS_ENV in os.environ:
        GOLDEN_DIRECTORY.mkdir(parents=True, exist_ok=True)
        bind(arguments, GOLDEN_DIRECTORY, writable=True)
    arguments.extend(["--ro-bind", str(ROOT / "scripts/test-worker-scope.py"), "/usr/bin/systemd-run"])
    # The root is read-only, so only an installed helper can be (and needs to be) masked.
    if Path(HELPER).exists():
        arguments += ["--ro-bind", str(helper), HELPER]
    arguments += ["--chdir", str(Path.cwd()), "--"]
    arguments.extend(
        ["/usr/bin/python3", str(Path(__file__).resolve()), "--enter", *command]
    )
    print(f"test isolation: state/logs {state}", file=sys.stderr, flush=True)
    if selected:
        # An explicit proof directory is the caller's to keep; nothing to clean up.
        os.execve(arguments[0], arguments, environment)
    with os.fdopen(os.pidfd_open(runner_pid), "rb") as runner:
        status = run_in_same_process_group(arguments, environment, runner)
    if status == 0:
        remove_state(state)
    exit_like(status)


def wait_for_test(child, runner):
    # A runner killed by an outer timeout cannot signal its separate test groups.
    # Watch the whole runner process, not just the thread that spawned this guard.
    with os.fdopen(os.pidfd_open(child.pid), "rb") as test:
        events = select.poll()
        events.register(test, select.POLLIN)
        events.register(runner, select.POLLIN)
        if test.fileno() not in dict(events.poll()):
            child.kill()
    return child.wait()


def run_in_same_process_group(arguments, environment, runner):
    """Wait for the sandboxed test and report its status as if this process were it.

    The test stays in this process group, so group signals from the test runner reach it
    directly. A termination signal sent to this parent alone is forwarded to bwrap, which
    stops the test; bwrap --die-with-parent stops it if this parent is killed.
    """
    forwarded = [signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT]
    children = []

    def forward(number, _frame):
        for child in children:
            child.send_signal(number)

    previous = {number: signal.getsignal(number) for number in forwarded}
    # exec keeps ignored signals ignored and resets handled ones: give the child exactly
    # what an exec from this process would have given it, and keep ignoring what was ignored.
    inherited = {
        number: signal.SIG_IGN if handler == signal.SIG_IGN else signal.SIG_DFL
        for number, handler in previous.items()
    }
    for number, disposition in inherited.items():
        if disposition != signal.SIG_IGN:
            signal.signal(number, forward)

    def restore_inherited_dispositions():
        for number, disposition in inherited.items():
            signal.signal(number, disposition)

    try:
        child = subprocess.Popen(
            arguments,
            env=environment,
            close_fds=False,
            preexec_fn=restore_inherited_dispositions,
        )
        children.append(child)
        return wait_for_test(child, runner)
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)


def make_directories_writable(directory):
    os.chmod(directory, stat.S_IRWXU)
    for entry in os.scandir(directory):
        if entry.is_dir(follow_symlinks=False):
            make_directories_writable(entry.path)


def remove_state(state):
    try:
        try:
            shutil.rmtree(state)
        except PermissionError:
            # Tests chmod fixture directories to 000 to provoke permission errors.
            make_directories_writable(state)
            shutil.rmtree(state)
    except OSError as error:
        # The test passed; a leftover directory must not turn it into a failure.
        print(f"test isolation: could not remove {state}: {error}", file=sys.stderr)


def exit_like(status):
    if status < 0:
        if -status != signal.SIGKILL:
            signal.signal(-status, signal.SIG_DFL)
        os.kill(os.getpid(), -status)
    raise SystemExit(status)


if __name__ == "__main__":
    try:
        if sys.argv[1:2] == ["--enter"]:
            enter(sys.argv[2:])
        elif sys.argv[1:2] == ["--"] and len(sys.argv) > 2:
            launch(sys.argv[2:])
        else:
            raise RuntimeError("usage: test-sandbox.py -- COMMAND [ARG ...]")
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(
            f"test isolation failed (no unsandboxed fallback): {error}", file=sys.stderr
        )
        raise SystemExit(1)
