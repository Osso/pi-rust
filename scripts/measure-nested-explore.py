#!/usr/bin/env python3
"""Count sub-agents that gave their task to a nested sub-agent as their first action, per project, agent type and model."""

import argparse
import collections
import json
import re
from pathlib import Path


SPAWN_RESULT = re.compile(r"\((agent_\d+)\) \[type: ([^,\]]+)")


def spawned_types(path):
    """Agent types by agent ID, from the spawn results in one transcript."""
    with path.open(errors="replace") as lines:
        return {agent: kind for line in lines if "[type: " in line for agent, kind in SPAWN_RESULT.findall(line)}


def read_child(path):
    """First spawn position, requests and input tokens of a sub-agent transcript; None for a main session."""
    child = {"calls": 0, "first_spawn": None, "requests": 0, "tokens": 0, "start": 0}
    with path.open(errors="replace") as lines:
        for number, line in enumerate(lines):
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if number == 0:
                if not entry.get("parentSession"):
                    return None
                child["day"] = entry.get("timestamp", "")[:10]
                child["parent"] = Path(entry["parentSession"]).name
            if entry.get("customType") == "child_assignment":
                child["agent"] = (entry.get("data") or {}).get("agentId")
            message = entry.get("message") or {}
            if message.get("role") == "assistant":
                add_reply(child, message)
    return child


def add_reply(child, message):
    usage = message.get("usage") or {}
    size = sum(usage.get(key) or 0 for key in ("input", "cacheRead", "cacheWrite"))
    child["model"] = child.get("model") or message.get("model")
    child["start"] = child["start"] or size
    child["requests"] += 1
    child["tokens"] += size
    for part in message.get("content") or []:
        if isinstance(part, dict) and part.get("type") == "toolCall":
            if part.get("name") == "spawn_agent" and child["first_spawn"] is None:
                child["first_spawn"] = child["calls"]
            child["calls"] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path, help="session folders")
    parser.add_argument("--since", default="2026-12-14", help="first day (YYYY-MM-DD)")
    options = parser.parse_args()
    paths = [path for root in options.roots for path in root.rglob("*.jsonl")]
    types = {path.name: spawned_types(path) for path in paths}
    groups = collections.defaultdict(list)
    for path in paths:
        child = read_child(path)
        if child and child["requests"] and child["day"] >= options.since:
            kind = types.get(child["parent"], {}).get(child.get("agent"), "?")
            groups[(path.parent.name[-40:], kind, child["model"])].append(child)
    print("agents spawned first requests Mtokens start-median last-start-day last-spawn-day folder type model")
    for (folder, kind, model), children in sorted(groups.items(), key=lambda item: -len(item[1])):
        spawners = [child for child in children if child["first_spawn"] is not None]
        starts = sorted(child["start"] for child in children)
        print(
            len(children),
            len(spawners),
            sum(child["first_spawn"] == 0 for child in spawners),
            sum(child["requests"] for child in children),
            round(sum(child["tokens"] for child in children) / 1e6, 1),
            starts[len(starts) // 2],
            max(child["day"] for child in children),
            max((child["day"] for child in spawners), default="-"),
            folder,
            kind,
            model,
        )


if __name__ == "__main__":
    main()
