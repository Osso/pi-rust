#!/usr/bin/env python3
"""Count how often each tool is called, and in how many sessions, to find tools that cost more than they give.

Reads session transcripts only. Prints tool names and counts, never arguments or text.
Main sessions and sub-agent sessions are counted together; copied calls count once.
"""

import argparse
import collections
import json
import pathlib

from session_paths import iso_time, newest_session_paths


def tool_calls(path, since, until):
    with path.open(errors="replace") as lines:
        for line in lines:
            if '"toolCall"' not in line:
                continue
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            message = entry.get("message") or {}
            if entry.get("type") != "message" or message.get("role") != "assistant":
                continue
            timestamp = iso_time(entry["timestamp"])
            if timestamp < since or (until is not None and timestamp >= until):
                continue
            for block in message.get("content") or []:
                if isinstance(block, dict) and block.get("type") == "toolCall":
                    yield block["id"], block["name"]


def count_tools(paths, since, until):
    calls, sessions, seen = collections.Counter(), collections.defaultdict(set), set()
    # File names start with the creation time, so a copied call counts for the session that made it.
    for path in sorted(paths, key=lambda path: path.name):
        for call_id, name in tool_calls(path, since, until):
            if call_id in seen:
                continue
            seen.add(call_id)
            calls[name] += 1
            sessions[name].add(path)
    return calls, sessions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session directories")
    parser.add_argument("--since", required=True, type=iso_time, help="inclusive ISO start")
    parser.add_argument("--until", type=iso_time, help="exclusive ISO end")
    options = parser.parse_args()
    calls, sessions = count_tools(newest_session_paths(options.roots), options.since, options.until)
    print("calls sessions tool")
    for name, count in calls.most_common():
        print(count, len(sessions[name]), name)


if __name__ == "__main__":
    main()
