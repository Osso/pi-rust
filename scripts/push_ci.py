#!/usr/bin/env python3
"""Push HEAD to origin/master and wait for the CI run of exactly that commit.

Exit 0: CI passed. Exit 1: CI failed or was cancelled; the failed jobs and the error lines are printed.
Exit 2: the push failed, or no result arrived in time.
"""

import argparse
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = "Osso/pi-rust"
ERROR_LINE = re.compile(r"\bFAILED\b|\bFAIL \[|panicked at|(?<!\w)error(\[E\d+\])?: |^\s*--> |Diff in ")
TIMESTAMP = re.compile(r"^\d{4}-\d\d-\d\dT[\d:.]+Z ?")
MAX_ERROR_LINES = 40


class CiError(Exception):
    """No CI result is known."""


def output_of(*command):
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        raise CiError(f"{' '.join(command)}: {(result.stderr or result.stdout).strip()}")
    return result.stdout


def find_run(sha):
    listing = output_of("github", "run", "list", REPO, "--sha", sha, "--workflow", "ci.yml", "--limit", "1")
    match = re.search(r"^(\d{8,})\b", listing, re.M)
    return match and match.group(1)


def conclusion_of(view):
    """The conclusion of a completed run, else None."""
    match = re.search(r"^Status:\s+completed\s+Conclusion:\s+(\S+)", view, re.M)
    return match and match.group(1)


def failed_jobs(view):
    return re.findall(r"^(\S.*?)\s{2,}completed\s+failure\b", view, re.M)


def wait_for_run(sha, deadline, interval):
    """Returns (run ID, view) of the completed run."""
    run_id = None
    last_error = "GitHub shows no CI run for this commit"
    while time.monotonic() < deadline:
        try:
            run_id = run_id or find_run(sha)
            if run_id:
                view = output_of("github", "run", "view", REPO, run_id)
                if conclusion_of(view):
                    return run_id, view
                last_error = f"run {run_id} is not completed"
        except CiError as error:
            last_error = str(error)
        time.sleep(interval)
    raise CiError(f"No CI result for {sha}: {last_error}")


def print_failures(run_id, view):
    for job in failed_jobs(view):
        log = output_of("github", "run", "logs", REPO, run_id, "--job", job)
        with tempfile.NamedTemporaryFile("w", prefix=f"ci-{run_id}-", suffix=".log", delete=False) as file:
            file.write(log)
        lines = [TIMESTAMP.sub("", line) for line in log.splitlines() if ERROR_LINE.search(line)]
        print(f"## {job}: {len(lines)} error lines, full log {file.name}")
        print("\n".join(line[-300:] for line in lines[:MAX_ERROR_LINES]))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--no-push", action="store_true", help="only wait for the run of HEAD")
    parser.add_argument("--timeout", type=float, default=1800, metavar="SECONDS", help="default 1800")
    parser.add_argument("--interval", type=float, default=15, metavar="SECONDS", help="default 15")
    args = parser.parse_args()
    try:
        sha = output_of("git", "rev-parse", "HEAD").strip()
        if not args.no_push:
            output_of("git", "push", "-q", "origin", f"{sha}:refs/heads/master")
        run_id, view = wait_for_run(sha, time.monotonic() + args.timeout, args.interval)
        conclusion = conclusion_of(view)
        print(f"{sha} CI {run_id}: {conclusion}")
        if conclusion == "success":
            return 0
        print_failures(run_id, view)
        return 1
    except CiError as error:
        print(error, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
