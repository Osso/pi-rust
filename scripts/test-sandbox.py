#!/usr/bin/python3
"""Linux test-process boundary, not a product runtime or hostile-code sandbox.

Usage: python3 scripts/test-sandbox.py -- COMMAND [ARG ...]
PI_TEST_SANDBOX_DIR selects an explicit private writable proof directory.
PI_TEST_NODE_DIR selects a Node distribution root (containing bin/node) that
oracles use instead of the host node, e.g. the version pinned by the source locks.
Otherwise logs/state are retained in a fresh pi-test-* directory under TMPDIR.
"""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
# Set for every guarded process. A guard that sees it is nested and shares its
# parent's private TMPDIR; the outermost guard never exposes the host TMPDIR.
NESTED_MARKER = "PI_TEST_GUARD_NESTED"
HELPER = "/home/osso/.cargo/bin/claude-memory"


def bind(arguments, source, writable=False):
    source = Path(source).absolute()
    arguments.extend(["--bind" if writable else "--ro-bind", str(source), str(source)])


def locked_delta_paths(lock):
    for delta in lock["deltas"]:
        checkout = Path(delta["checkout"])
        result = subprocess.run(
            ["git", "-C", str(checkout), "rev-parse", "HEAD"],
            capture_output=True, text=True,
        )
        if result.returncode != 0:
            raise RuntimeError(f"cannot verify locked delta HEAD at {checkout}: {result.stderr.strip()}")
        actual = result.stdout.strip()
        if actual != delta["commit"]:
            raise RuntimeError(f"locked delta HEAD mismatch at {checkout}: expected {delta['commit']}, got {actual}")
        for relative, expected in delta["modules"].items():
            module = checkout / relative
            try:
                actual = hashlib.sha256(module.read_bytes()).hexdigest()
            except OSError as error:
                raise RuntimeError(f"cannot read locked delta module {module}: {error}") from error
            if actual != expected:
                raise RuntimeError(f"locked delta module SHA256 mismatch at {module}: expected {expected}, got {actual}")
        yield checkout


def node_modules_dependency_roots(reference):
    node_modules = Path(reference) / "node_modules"
    if not node_modules.is_symlink():
        return
    dependency_root = node_modules.resolve()
    if not dependency_root.is_dir():
        raise RuntimeError(f"node_modules symlink target is missing: {dependency_root}")
    yield dependency_root


def reference_inputs():
    lock = json.loads((ROOT / "docs/porting/source-lock.json").read_text())
    deltas = json.loads((ROOT / "docs/porting/delta-lock.json").read_text())
    references = [
        ROOT,
        Path(lock["worktree"]),
        *locked_delta_paths(deltas),
    ]
    for reference in references:
        yield reference
        yield from node_modules_dependency_roots(reference)
        git_file = reference / ".git"
        if git_file.is_file():
            git_dir = (
                reference / git_file.read_text().strip().removeprefix("gitdir: ")
            ).resolve()
            # Linked worktree metadata points back to its repository's common Git directory.
            yield git_dir.parent.parent


def pyrun_inputs():
    # Console scripts are regular files; their shebang, not the launcher path,
    # identifies the venv and standalone Python runtime that must be visible.
    executable = shutil.which("pyrun-jsonl")
    if not executable:
        return
    executable = Path(executable)
    yield executable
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
    path_entries = [*node_entries, *tool_directories, "/usr/bin", "/bin", "/home/osso/.local/bin"]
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
    state = Path(os.environ["PI_CODING_AGENT_DIR"]).parent
    for writable in dict.fromkeys([state, Path(os.environ["TMPDIR"])]):
        bind(devices, writable, writable=True)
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
    if not shutil.which("bwrap"):
        raise RuntimeError(
            "test isolation requires bubblewrap; no unsandboxed fallback"
        )
    parent_tmp = Path(os.environ.get("TMPDIR", "/tmp")).absolute()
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
        "--tmpfs",
        "/root",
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
    node_inputs = [node_directory] if node_directory else []
    for source in dict.fromkeys([*reference_inputs(), *pyrun_inputs(), *test_tools, *node_inputs]):
        bind(arguments, source)
    # Parent-created literal fixture files and sockets must survive nested guards.
    # Never expose the host's TMPDIR; the initial guard supplies private TMPDIR.
    if nested:
        bind(arguments, parent_tmp, writable=True)
    bind(arguments, state, writable=True)
    arguments.extend(
        ["--ro-bind", str(helper), HELPER, "--chdir", str(Path.cwd()), "--"]
    )
    arguments.extend(
        ["/usr/bin/python3", str(Path(__file__).resolve()), "--enter", *command]
    )
    print(f"test isolation: state/logs {state}", file=sys.stderr, flush=True)
    # Replacing the runner retains normal PTY descriptors and process groups;
    # no PID namespace or wrapper wait changes the oracle watchdog contract.
    os.execve(arguments[0], arguments, environment)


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
