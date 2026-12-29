#!/usr/bin/env python3
"""Count sub-agents that gave their task to a nested sub-agent as their first action, per project, agent type and model."""

import argparse
import collections
import json
import statistics
from pathlib import Path

from session_paths import iso_time, newest_session_paths, session_key


def read_entries(lines):
    for line in lines:
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if isinstance(entry, dict):
            yield entry


def read_agent_types(path):
    """Read agent types from successful spawn and attach results in a parent transcript."""
    types = {}
    with path.open(errors="replace") as lines:
        for entry in read_entries(lines):
            message = entry.get("message")
            if entry.get("type") != "message" or not isinstance(message, dict) or message.get("role") != "toolResult":
                continue
            if message.get("toolName") not in ("spawn_agent", "attach_session_agent") or message.get("isError"):
                continue
            details = message.get("details")
            agent = details.get("agent") if isinstance(details, dict) else None
            if not isinstance(agent, dict):
                continue
            agent_id, kind = agent.get("id"), agent.get("agentType")
            if isinstance(agent_id, str) and agent_id and isinstance(kind, str) and kind:
                types[agent_id] = kind
    return types


def read_child(path, since, until):
    """Read the whole child body only if its start time is in the window."""
    with path.open(errors="replace") as lines:
        entries = read_entries(lines)
        header = next(entries, {})
        if not header.get("parentSession") or not header.get("timestamp"):
            return None
        started = iso_time(header["timestamp"])
        if started < since or (until is not None and started >= until):
            return None
        child = {
            "day": started.date().isoformat(),
            "parent": session_key(Path(header["parentSession"])),
            "calls": 0,
            "first_spawn": None,
            "requests": 0,
            "tokens": 0,
            "start": 0,
        }
        for entry in entries:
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
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="The window selects children by start time. The report counts all requests from each selected child.",
    )
    parser.add_argument("roots", nargs="+", type=Path, help="session folders")
    parser.add_argument(
        "--since",
        type=iso_time,
        default="2026-12-14",
        help=(
            "include children started at or after this ISO date or time "
            "(UTC if no zone; default: %(default)s)"
        ),
    )
    parser.add_argument(
        "--until",
        type=iso_time,
        help="exclude children started at or after this ISO date or time (UTC if no zone)",
    )
    options = parser.parse_args()
    paths = {session_key(path): path for path in newest_session_paths(options.roots)}
    types = {}
    groups = collections.defaultdict(list)
    for path in paths.values():
        child = read_child(path, options.since, options.until)
        if child and child["requests"]:
            parent = child["parent"]
            if parent in paths and parent not in types:
                types[parent] = read_agent_types(paths[parent])
            kind = types.get(parent, {}).get(child.get("agent"), "?")
            groups[(path.parent.name[-40:], kind, child["model"])].append(child)
    print("agents spawned first requests Mtokens start-median last-start-day last-spawn-day folder type model")
    for (folder, kind, model), children in sorted(groups.items(), key=lambda item: -len(item[1])):
        spawners = [child for child in children if child["first_spawn"] is not None]
        print(
            len(children),
            len(spawners),
            sum(child["first_spawn"] == 0 for child in spawners),
            sum(child["requests"] for child in children),
            round(sum(child["tokens"] for child in children) / 1e6, 1),
            statistics.median(child["start"] for child in children),
            max(child["day"] for child in children),
            max((child["day"] for child in spawners), default="-"),
            folder,
            kind,
            model,
        )


if __name__ == "__main__":
    main()
