#!/usr/bin/env python3
"""Replay known fixes of this repository as tasks with a hidden test.

A task is a commit that changed source and tests. An agent gets the source of its parent, without
later history, and a task text; the tests that the commit added or changed decide.

  check COMMIT...          is the commit a valid task: its tests compile on the old source and fail
  prepare COMMIT DIR       export the old source to DIR as a new Git repository with one commit
  score COMMIT DIR         copy the hidden tests into DIR and run them
  cost TRANSCRIPT DIR      requests, tokens and time of the agent, and paths outside DIR that it named

`check` uses the worktree --worktree, which it moves to other commits. Prints one JSON line per task.
"""
import argparse
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
from datetime import datetime
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
# The test runner depends on the present host, not on the old source.
RUNNER_FILES = ("scripts/cargo-runner.sh", "scripts/test-sandbox.py")
TEST_ATTRIBUTE = re.compile(r"#\[(?:tokio::)?test\b")


def git(*args, cwd=REPO):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout


def is_test_file(path):
    return path.endswith(".rs") and ("/tests/" in path or Path(path).name in ("tests.rs",) or path.endswith("_tests.rs"))


def changed_files(commit):
    return git("diff", "--name-only", f"{commit}^", commit).split()


def test_names(source):
    """Test functions of a Rust source with their body text."""
    tests = {}
    pieces = TEST_ATTRIBUTE.split(source)[1:]
    for piece in pieces:
        match = re.search(r"\bfn (\w+)", piece)
        if match:
            tests[match[1]] = piece
    return tests


def show(revision, path):
    result = subprocess.run(["git", "show", f"{revision}:{path}"], cwd=REPO, capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else ""


def new_tests(commit, path):
    before, after = test_names(show(f"{commit}^", path)), test_names(show(commit, path))
    return sorted(name for name, body in after.items() if before.get(name) != body)


def test_target(root, path):
    """Cargo arguments of the test binary that contains `path`."""
    crate, _, rest = path.partition("/tests/")
    if not rest or "/src/" in crate + "/":
        return path.split("/")[1], ["--lib"]
    module = rest.split("/")[0].removesuffix(".rs")
    package = Path(crate).name
    manifest = (root / crate / "Cargo.toml").read_text()
    if re.search(rf'name = "{module}"', manifest) or "autotests = false" not in manifest:
        return package, ["--test", module]
    for suite in sorted((root / crate / "tests").glob("suite_*.rs")):
        if re.search(rf'"{module}(\.rs|/mod\.rs)"', suite.read_text()):
            return package, ["--test", suite.stem]
    raise SystemExit(f"no test target contains {path}")


def hidden_tests(commit, root):
    """Test names by Cargo target."""
    groups = {}
    for path in filter(is_test_file, changed_files(commit)):
        names = new_tests(commit, path)
        if names:
            package, target = test_target(root, path)
            groups.setdefault((package, *target), []).extend(names)
    return groups


def copy_hidden_files(commit, root):
    for path in filter(is_test_file, changed_files(commit)):
        content = show(commit, path)
        target = root / path
        if content:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(content)
        else:
            target.unlink(missing_ok=True)


def copy_runner(root):
    for path in RUNNER_FILES:
        shutil.copy2(REPO / path, root / path)


def run_tests(commit, root, target_dir):
    environment = {**os.environ, "CARGO_INCREMENTAL": "1", "CARGO_TARGET_DIR": str(target_dir)}
    results, compiled, errors = {}, True, []
    for (package, *target), names in hidden_tests(commit, root).items():
        command = ["timeout", "1500", "cargo", "test", "-p", package, *target, "--", *names]
        output = subprocess.run(command, cwd=root, env=environment, capture_output=True, text=True)
        text = output.stdout + output.stderr
        found = re.findall(r"^test (\S+) \.\.\. (ok|FAILED)", text, re.M)
        results.update({name: state for name, state in found if name.split("::")[-1] in names})
        if "could not compile" in text or not found:
            compiled = False
            errors += re.findall(r"^error.*", text, re.M)[:3]
    return {"compiled": compiled, "tests": results, "errors": errors}


def check(commit, worktree, target_dir):
    git("checkout", "-q", "--force", "--detach", f"{commit}^", cwd=worktree)
    copy_runner(worktree)
    copy_hidden_files(commit, worktree)
    old = run_tests(commit, worktree, target_dir)
    failing = [name for name, state in old["tests"].items() if state == "FAILED"]
    return {"commit": commit, "valid": old["compiled"] and bool(failing), "failing": failing, **old}


def prepare(commit, directory):
    directory.mkdir(parents=True)
    archive = subprocess.run(["git", "archive", f"{commit}^"], cwd=REPO, check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(directory, filter="fully_trusted")
    copy_runner(directory)
    git("init", "-q", "-b", "master", cwd=directory)
    git("add", "-A", cwd=directory)
    git("commit", "-qm", "Source", cwd=directory)
    return {"commit": commit, "directory": str(directory)}


def score(commit, directory, target_dir):
    copy_hidden_files(commit, directory)
    result = run_tests(commit, directory, target_dir)
    states = result["tests"].values()
    return {"commit": commit, "passed": result["compiled"] and bool(states) and "FAILED" not in states, **result}


def cost(transcript, directory):
    """Token use of a session file. `outside` names other copies of the source in tool arguments.

    `seconds` leaves out the time before a later user message: a stopped worker continues with one."""
    totals = {"input": 0, "cacheRead": 0, "cacheWrite": 0, "output": 0}
    requests, times, stopped, outside = 0, [], 0, set()
    for line in transcript.read_text(errors="replace").splitlines():
        entry = json.loads(line)
        if not entry.get("timestamp"):
            continue
        times.append(datetime.fromisoformat(entry["timestamp"].replace("Z", "+00:00")))
        message = entry.get("message") or {}
        if message.get("role") == "user" and requests:
            stopped += (times[-1] - times[-2]).total_seconds()
        if message.get("role") != "assistant":
            continue
        requests += 1
        for key in totals:
            totals[key] += (message.get("usage") or {}).get(key) or 0
        for block in message.get("content") or []:
            if isinstance(block, dict) and block.get("type") == "toolCall":
                paths = re.findall(r"/home/osso/pi-rust/[\w./-]*", json.dumps(block.get("arguments")))
                outside.update(path for path in paths if not path.startswith(str(directory)))
    seconds = round((times[-1] - times[0]).total_seconds() - stopped)
    return {"requests": requests, **totals, "seconds": seconds, "outside": sorted(outside)[:20]}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--target-dir", type=Path, help="Cargo target directory (default: target in the source)")
    commands = parser.add_subparsers(dest="command", required=True)
    checking = commands.add_parser("check")
    checking.add_argument("--worktree", type=Path, required=True)
    checking.add_argument("commits", nargs="+")
    for name in ("prepare", "score"):
        command = commands.add_parser(name)
        command.add_argument("commit")
        command.add_argument("directory", type=Path)
    costing = commands.add_parser("cost")
    costing.add_argument("transcript", type=Path)
    costing.add_argument("directory", type=Path)
    options = parser.parse_args()
    if options.command == "check":
        target_dir = options.target_dir or options.worktree / "target"
        for commit in options.commits:
            print(json.dumps(check(commit, options.worktree, target_dir)), flush=True)
    elif options.command == "cost":
        print(json.dumps(cost(options.transcript, options.directory)))
    elif options.command == "prepare":
        print(json.dumps(prepare(options.commit, options.directory)))
    else:
        target_dir = options.target_dir or options.directory / "target"
        print(json.dumps(score(options.commit, options.directory, target_dir)))


if __name__ == "__main__":
    sys.exit(main())
