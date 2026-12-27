#!/usr/bin/env python3
"""Show how many tokens the first request after each compaction read from the cache.

Prints times, session IDs, models and token counts only, never message text.
Cases with a gap above 55 minutes are marked "expired": the cache lives 1 hour.
"""

import argparse
import json
from datetime import datetime
from pathlib import Path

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
        read, written = usage.get("cacheRead") or 0, usage.get("cacheWrite") or 0
        if message.get("role") != "assistant" or not read + written:
            continue
        time = parse_time(entry["timestamp"])
        if compacted and previous:
            gap = (time - previous).total_seconds() / 60
            yield time, path.stem[-36:], message.get("model"), gap, read, written
        previous, compacted = time, False


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sessions", type=Path, nargs="+", help="session directories, searched recursively")
    parser.add_argument("--since", type=parse_time, required=True, help="ISO time with timezone")
    options = parser.parse_args()
    paths = {path for root in options.sessions for path in root.rglob("*.jsonl")}
    recent = [path for path in paths if path.stat().st_mtime >= options.since.timestamp()]
    rows = sorted(row for path in recent for row in first_requests_after_compaction(path) if row[0] >= options.since)
    print("time session model gap_minutes read written state")
    for time, session, model, gap, read, written in rows:
        state = "expired" if gap > CACHE_MINUTES else "clean"
        print(f"{time:%Y-%m-%dT%H:%M:%SZ} {session} {model} {gap:.0f} {read} {written} {state}")


if __name__ == "__main__":
    main()
