#!/usr/bin/env python3
"""Show where the time of Pi sessions goes: model, tools, waits and idle time.

Reads session transcripts (JSONL) and prints totals only, never message text.
Each interval between two entries counts for the entry that ends it. Parallel
tool calls are not counted twice, so the hours are elapsed session time.
"""

import argparse
import collections
import json
import re
import sys
import time
from datetime import datetime
from pathlib import Path

COMMAND_KINDS = (
    ("deploy", re.compile(r"\./deploy\.sh")),
    ("CI wait", re.compile(r"run['\", ]+view|checks['\", ]+--watch")),
    ("tests", re.compile(r"cargo['\", (]+test|phpunit|pytest|run test|vitest|playwright")),
    ("build or lint", re.compile(r"cargo|phpstan|docker['\", ]+build|npm['\", ]+run")),
    ("remote command", re.compile(r"\bssh\b|kubectl")),
    ("sleep or poll", re.compile(r"\bsleep\b")),
)
WAIT_STEPS = ((60, "under 1 min"), (300, "1 to 5 min"), (900, "5 to 15 min"), (float("inf"), "over 15 min"))


def parse_arguments():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="+", type=Path, help="session directories or JSONL files")
    parser.add_argument("--days", type=float, default=3, help="period before now (default: 3)")
    parser.add_argument("--by-session", action="store_true", help="also print one line for each main session")
    return parser.parse_args()


def session_files(paths, start):
    for path in paths:
        for file in [path] if path.is_file() else path.rglob("*.jsonl"):
            if "detached-jobs" not in file.parts and file.stat().st_mtime >= start:
                yield file


def entries(file):
    with file.open(errors="replace") as lines:
        for line in lines:
            try:
                yield json.loads(line)
            except ValueError:
                continue  # A live session can end in a partial line.


def tool_kind(name, arguments):
    if name not in ("pyrun_eval", "bash"):
        return f"tool {name}"
    text = json.dumps(arguments)
    return next((f"command: {kind}" for kind, pattern in COMMAND_KINDS if pattern.search(text)), "command: other")


def wait_step(seconds):
    return next(label for limit, label in WAIT_STEPS if seconds < limit)


def measure_session(file, start):
    """Returns (is_sub_agent, seconds by kind, count by kind)."""
    seconds, counts, calls = collections.Counter(), collections.Counter(), {}
    is_sub_agent, previous = False, None
    for entry in entries(file):
        if entry.get("type") == "session":
            is_sub_agent = bool(entry.get("parentSession"))
        if entry.get("type") not in ("message", "custom_message") or "timestamp" not in entry:
            continue
        now = datetime.fromisoformat(entry["timestamp"].replace("Z", "+00:00")).timestamp()
        message = entry.get("message") or {}
        role = message.get("role", "custom")
        if previous is not None and now >= start:
            elapsed = max(0, now - max(previous, start))
            kind = interval_kind(role, message, calls, elapsed)
            seconds[kind] += elapsed
            counts[kind] += 1
        if role == "assistant":
            for part in message.get("content") or []:
                if isinstance(part, dict) and part.get("type") == "toolCall":
                    calls[part["id"]] = (part["name"], part.get("arguments"))
        previous = now
    return is_sub_agent, seconds, counts


def interval_kind(role, message, calls, elapsed):
    if role == "assistant":
        return "model"
    if role != "toolResult":
        return "idle before a message"
    name, arguments = calls.get(message.get("toolCallId"), (message.get("toolName"), {}))
    if name == "wait_agent":
        return f"wait_agent {wait_step(elapsed)}"
    return tool_kind(name, arguments)


def print_table(title, seconds, counts):
    idle = seconds["idle before a message"]
    active = sum(seconds.values()) - idle
    print(f"\n{title}: active {active / 3600:.1f} h, idle before a message {idle / 3600:.1f} h")
    for kind, value in seconds.most_common(16):
        if kind != "idle before a message" and value >= 60:
            share = 100 * value / active
            print(f"  {kind:32} {value / 3600:7.2f} h {share:5.1f} % {counts[kind]:7} times")


def main():
    arguments = parse_arguments()
    start = time.time() - arguments.days * 86400
    totals = {False: (collections.Counter(), collections.Counter()), True: (collections.Counter(), collections.Counter())}
    sessions = collections.Counter()
    main_rows = []
    for file in session_files(arguments.paths, start):
        is_sub_agent, seconds, counts = measure_session(file, start)
        if not seconds:
            continue
        sessions[is_sub_agent] += 1
        totals[is_sub_agent][0].update(seconds)
        totals[is_sub_agent][1].update(counts)
        if not is_sub_agent:
            main_rows.append((file.stem[-36:], seconds, counts))
    if not sessions:
        sys.exit("No session has entries in this period.")
    print_table(f"Main sessions ({sessions[False]})", *totals[False])
    print_table(f"Sub-agents ({sessions[True]})", *totals[True])
    if arguments.by_session:
        for session_id, seconds, counts in sorted(main_rows, key=lambda row: -sum(row[1].values())):
            print_table(session_id, seconds, counts)


if __name__ == "__main__":
    main()
