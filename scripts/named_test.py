#!/usr/bin/env python3
"""Run named tests: find the test program of each module, build it, run it, print the results.

NAME is MODULE[::FILTER], for example main_process::part_1::terminal_ or server_daemon::health.
MODULE is a test program or a module inside one. For unit tests use PACKAGE/lib::FILTER.
PACKAGE/MODULE::FILTER selects the package when several have the module.

Exit 0: each NAME ran at least one test and all passed. Exit 1: a build or test failed, or no test matched.
Exit 2: a NAME has no test program or more than one.
"""

import argparse
import difflib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOG = Path("/tmp/claude/cargo.out")
TAIL_LINES = 60
MAX_SUGGESTIONS = 10


class SelectionError(Exception):
    """A NAME does not select exactly one test program."""


def test_targets():
    """(package, target name, source path) of each integration test program."""
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=ROOT, capture_output=True, text=True, check=True,
    )
    return [
        (package["name"], target["name"], Path(target["src_path"]))
        for package in json.loads(metadata.stdout)["packages"]
        for target in package["targets"]
        if "test" in target["kind"]
    ]


def select(name, targets):
    """The cargo arguments for one NAME."""
    package, slash, path = name.rpartition("/")
    module, _, rest = path.partition("::")
    if module == "lib":
        if not slash or not rest:
            raise SelectionError(f"{name}: unit tests need PACKAGE/lib::FILTER")
        return ["-p", package, "--lib", rest]
    candidates = [target for target in targets if not slash or target[0] == package]
    found = [(owner, target, rest) for owner, target, _ in candidates if target == module]
    if not found:
        declared = re.compile(rf"^\s*(pub(\([^)]*\))? )?mod {re.escape(module)}\s*[;{{]", re.M)
        found = [(owner, target, path) for owner, target, source in candidates if declared.search(source.read_text())]
    if len(found) != 1:
        programs = ", ".join(f"{owner}/{target}" for owner, target, _ in found) or "none"
        raise SelectionError(f"{name}: test programs with module {module}: {programs}")
    owner, target, test_filter = found[0]
    return ["-p", owner, "--test", target, *([test_filter] if test_filter else [])]


def suggest(name, listing):
    """Full names of the listed tests that NAME probably means."""
    tests = re.findall(r"^(\S+): test$", listing, re.M)
    wanted = name.rpartition("::")[2]
    containing = [test for test in tests if wanted in test]
    by_last_part = {test.rpartition("::")[2]: test for test in tests}
    close = [by_last_part[part] for part in difflib.get_close_matches(wanted, by_last_part)]
    return (containing or close)[:MAX_SUGGESTIONS]


def list_tests(program_arguments):
    """The `--list` output of a test program that is already built."""
    return subprocess.run(
        ["cargo", "test", *program_arguments, "--", "--list"],
        cwd=ROOT, env={**os.environ, "CARGO_INCREMENTAL": "1"}, capture_output=True, text=True, check=True,
    ).stdout


def run(name, arguments, log):
    """Runs one NAME and prints its result; True when at least one test ran and all passed."""
    environment = {**os.environ, "CARGO_INCREMENTAL": "1"}
    result = subprocess.run(
        ["cargo", "test", *arguments], cwd=ROOT, env=environment, text=True,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    log.write(result.stdout)
    passed = sum(int(count) for count in re.findall(r"^test result: .*?(\d+) passed", result.stdout, re.M))
    warnings = re.findall(r"^warning: .*", result.stdout, re.M)
    if result.returncode:
        print(f"FAILED {name} ({' '.join(arguments)})")
        print("\n".join(result.stdout.splitlines()[-TAIL_LINES:]))
    elif not passed:
        print(f"NO TEST MATCHED {name} ({' '.join(arguments)})")
        program_arguments = arguments[:3] if "--lib" in arguments else arguments[:4]
        print("\n".join(["Tests with a similar name:", *(suggest(name, list_tests(program_arguments)) or ["none"])]))
    else:
        print("\n".join([f"ok {name}: {passed} passed ({' '.join(arguments)})", *warnings]))
    return result.returncode == 0 and passed > 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="+", metavar="NAME")
    parser.add_argument("--dry-run", action="store_true", help="print the cargo arguments and run nothing")
    args = parser.parse_args()
    try:
        targets = test_targets()
        selections = [(name, select(name, targets)) for name in args.names]
    except SelectionError as error:
        print(error, file=sys.stderr)
        return 2
    if args.dry_run:
        print("\n".join(" ".join(["cargo test", *arguments]) for _, arguments in selections))
        return 0
    LOG.parent.mkdir(parents=True, exist_ok=True)
    with LOG.open("w") as log:
        # Stop at the first failure: a compile error would repeat for each program.
        passed = all(run(name, arguments, log) for name, arguments in selections)
    print(f"Full log: {LOG}")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
