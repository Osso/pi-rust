#!/usr/bin/env python3
"""Report token usage for the first qualifying request after each compaction.

A request qualifies if it has input tokens, cache reads, or cache writes. The
report requires a qualifying request before the compaction to calculate the gap.
The read and written columns show cache token counts. The input column shows
input tokens as recorded separately from cache reads and writes. The report
never includes message text. A gap above 55 minutes is marked "expired".

Across all session directories, the report uses the newest copy by file
modification time for each session UUID (or filename stem if there is no UUID).
If you copy this script to another host, copy session_paths.py alongside it.
"""

import argparse
import json
from datetime import datetime
from pathlib import Path

from session_paths import newest_session_paths

CACHE_MINUTES = 55


def parse_time(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def read_entries(path):
    with path.open(errors="replace") as lines:
        for line in lines:
            if '"compaction"' not in line and '"assistant"' not in line:
                continue
            try:
                yield json.loads(line)
            except ValueError:
                continue


def first_requests_after_compaction(path):
    previous = None
    compacted = False
    for entry in read_entries(path):
        if entry.get("type") == "compaction":
            compacted = True
        message = entry.get("message") or {}
        usage = message.get("usage") or {}
        input_tokens = usage.get("input") or 0
        read, written = usage.get("cacheRead") or 0, usage.get("cacheWrite") or 0
        if message.get("role") != "assistant" or max(input_tokens, read, written) <= 0:
            continue
        time = parse_time(entry["timestamp"])
        if compacted and previous:
            gap = (time - previous).total_seconds() / 60
            yield time, path.stem[-36:], message.get("model"), gap, read, written, input_tokens
        previous, compacted = time, False


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sessions", type=Path, nargs="+", help="session directories, searched recursively")
    parser.add_argument("--since", type=parse_time, required=True, help="ISO time with timezone")
    options = parser.parse_args()
    paths = newest_session_paths(options.sessions)
    recent = [path for path in paths if path.stat().st_mtime >= options.since.timestamp()]
    rows = sorted(row for path in recent for row in first_requests_after_compaction(path) if row[0] >= options.since)
    print("time session model gap_minutes read written state input")
    for time, session, model, gap, read, written, input_tokens in rows:
        state = "expired" if gap > CACHE_MINUTES else "clean"
        print(f"{time:%Y-%m-%dT%H:%M:%SZ} {session} {model} {gap:.0f} {read} {written} {state} {input_tokens}")


if __name__ == "__main__":
    main()
