#!/usr/bin/env python3
"""Count sub-agent starts by type and day, and direct file searches, of main sessions per project and model."""

import argparse
import collections
import json
import re
from pathlib import Path

from session_paths import iso_time

SEARCH_TOOLS = {"read", "grep", "find", "ls", "symbol", "references", "outline"}
COMMAND_TOOLS = {"bash", "pyrun_eval"}
COMMAND_SEARCH = re.compile(
    r"\b(?:rg|fd|cat|grep)\b|read_text\(|\bgit\b.{0,20}\b(?:show|grep)\b"
)


def count_main_session(path, since, groups):
    with path.open(errors="replace") as lines:
        for number, line in enumerate(lines):
            if number and '"toolCall"' not in line:
                continue
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if number == 0 and entry.get("parentSession"):
                return
            message = entry.get("message") or {}
            if message.get("role") != "assistant":
                continue
            timestamp = entry.get("timestamp")
            if not timestamp or iso_time(timestamp) < since:
                continue
            counts, days, sessions = groups[(path.parent.name[-40:], message.get("model"))]
            count_calls(message, counts)
            days[timestamp[:10]] += sum(is_spawn(part) for part in message.get("content") or [])
            sessions.add(path.name)


def is_spawn(part):
    return isinstance(part, dict) and part.get("type") == "toolCall" and part.get("name") == "spawn_agent"


def count_calls(message, counts):
    for part in message.get("content") or []:
        if not isinstance(part, dict) or part.get("type") != "toolCall":
            continue
        if part.get("name") == "spawn_agent":
            counts["spawn " + str((part.get("arguments") or {}).get("agentType"))] += 1
        elif part.get("name") in SEARCH_TOOLS:
            counts["search"] += 1
        elif part.get("name") in COMMAND_TOOLS and COMMAND_SEARCH.search(json.dumps(part.get("arguments"))):
            counts["command with search"] += 1
        else:
            counts["other"] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path, help="session folders")
    parser.add_argument(
        "--since", type=iso_time, default="2026-12-22",
        help="first ISO date or time (default: %(default)s UTC)",
    )
    options = parser.parse_args()
    groups = collections.defaultdict(lambda: (collections.Counter(), collections.Counter(), set()))
    for root in options.roots:
        for path in root.rglob("*.jsonl"):
            count_main_session(path, options.since, groups)
    for (folder, model), (counts, days, sessions) in sorted(groups.items(), key=lambda item: -item[1][0].total()):
        print(folder, model, f"sessions {len(sessions)}", dict(counts.most_common()))
        print("    agents started per day:", dict(sorted(days.items())))


if __name__ == "__main__":
    main()
