#!/usr/bin/env python3
"""Count sub-agent starts by type and direct file searches of main sessions, per project and model."""

import argparse
import collections
import json
from pathlib import Path

SEARCH_TOOLS = {"read", "grep", "find", "ls", "symbol", "references", "outline"}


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
            if message.get("role") == "assistant" and entry.get("timestamp", "") >= since:
                count_calls(message, groups[(path.parent.name[-40:], message.get("model"))])


def count_calls(message, counts):
    for part in message.get("content") or []:
        if not isinstance(part, dict) or part.get("type") != "toolCall":
            continue
        if part.get("name") == "spawn_agent":
            counts["spawn " + str((part.get("arguments") or {}).get("agentType"))] += 1
        elif part.get("name") in SEARCH_TOOLS:
            counts["search"] += 1
        else:
            counts["other"] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path, help="session folders")
    parser.add_argument("--since", default="2026-12-22", help="first day (YYYY-MM-DD)")
    options = parser.parse_args()
    groups = collections.defaultdict(collections.Counter)
    for root in options.roots:
        for path in root.rglob("*.jsonl"):
            count_main_session(path, options.since, groups)
    for (folder, model), counts in sorted(groups.items(), key=lambda item: -item[1].total()):
        print(folder, model, dict(counts.most_common()))


if __name__ == "__main__":
    main()
