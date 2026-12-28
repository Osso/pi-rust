#!/usr/bin/env python3
"""Show where pyrun_eval calls spend their time, per kind of work and per session folder.

Reads session transcripts only. Prints counts, hours and program names, never command text.
"""

import argparse
import collections
import datetime
import json
import pathlib
import re

KINDS = [
    ("cargo test", r"cargo\b.{0,300}?['\"\s](test|nextest)\b"),
    ("cargo other", r"cargo\b.{0,300}?['\"\s](clippy|check|build|run|rustc|doc)\b"),
    ("deploy", r"deploy\.sh"),
    ("sleep or poll", r"\bsleep\s*\(|['\"]sleep['\"]"),
    ("ssh", r"\bssh\b"),
]
PROGRAM = re.compile(r"\b(?:run|cli)\.(?:(?:command|cmd)\(\s*['\"]([^'\"]+)|(\w+)\()")


def parse_time(text):
    return datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))


def kind_of(code):
    for name, pattern in KINDS:
        if re.search(pattern, code, re.S):
            return name
    return "other program" if PROGRAM.search(code) else "python only"


def program_of(code):
    match = PROGRAM.search(code)
    if not match:
        return "-"
    return (match[1] or match[2]).rsplit("/", 1)[-1][:30]


def pyrun_calls(path, since):
    """Yield (call id, code, seconds) for each finished call that started after `since`."""
    started = {}
    with path.open(errors="replace") as lines:
        for line in lines:
            if "pyrun_eval" not in line and '"toolResult"' not in line:
                continue
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            message = entry.get("message") or {}
            if message.get("role") == "assistant":
                for block in message.get("content") or []:
                    if isinstance(block, dict) and block.get("type") == "toolCall" and block.get("name") == "pyrun_eval":
                        code = str((block.get("arguments") or {}).get("code", ""))
                        started[block["id"]] = (parse_time(entry["timestamp"]), code)
            elif message.get("toolCallId") in started:
                start, code = started.pop(message["toolCallId"])
                if start >= since:
                    seconds = (parse_time(entry["timestamp"]) - start).total_seconds()
                    yield message["toolCallId"], code, seconds


def print_table(title, rows, limit):
    print(f"\n{title:42}{'calls':>8}{'hours':>9}{'median s':>10}{'over 60 s':>10}")
    for name, times in sorted(rows.items(), key=lambda row: -sum(row[1]))[:limit]:
        times.sort()
        long_calls = sum(seconds > 60 for seconds in times)
        print(f"{name[-41:]:42}{len(times):8}{sum(times) / 3600:9.1f}{times[len(times) // 2]:10.1f}{long_calls:10}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session folders to read")
    parser.add_argument("--since", required=True, help="first day, YYYY-MM-DD (UTC)")
    parser.add_argument("--top", type=int, default=25, help="rows per table (default 25)")
    options = parser.parse_args()
    since = parse_time(options.since + "T00:00:00+00:00")
    kinds, folders, programs = (collections.defaultdict(list) for _ in range(3))
    seen = set()
    for root in options.roots:
        for path in root.rglob("*.jsonl"):
            if path.stat().st_mtime < since.timestamp():
                continue
            folder = path.relative_to(root).parts[0]
            for call_id, code, seconds in pyrun_calls(path, since):
                if call_id in seen:
                    continue
                seen.add(call_id)
                kind = kind_of(code)
                kinds[kind].append(seconds)
                folders[f"{folder[-24:]} {kind}"].append(seconds)
                if kind in ("other program", "sleep or poll"):
                    programs[f"{kind}: {program_of(code)}"].append(seconds)
    print_table("kind", kinds, options.top)
    print_table("folder and kind", folders, options.top)
    print_table("first program", programs, options.top)


if __name__ == "__main__":
    main()
