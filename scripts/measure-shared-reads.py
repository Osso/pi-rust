#!/usr/bin/env python3
"""Measure how much tool text a sub-agent gets that an earlier sub-agent already got.

Reads session transcripts only. Prints model names, tool names and character counts, never text;
--files also prints the paths of the files that siblings share most.
A line counts as shared when another sub-agent in the same roots received the same line before, within the
last 24 hours. Lines shorter than 25 characters and lines that one agent gets twice are left out.
"siblings" is the part that a sub-agent of the same parent session had received.
"top" is the shared part of the lines that at least five agents received.
In the file table "early" is the part of the sibling text that an agent read in its first five requests.
"""

import argparse
import collections
import json
import pathlib

from session_paths import iso_time, newest_session_paths

MIN_LINE = 25
EARLY_REQUESTS = 5
WINDOW = 24 * 3600


def entries(path):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                yield json.loads(line)
            except ValueError:
                continue


def result_lines(message):
    content = message.get("content")
    parts = content if isinstance(content, list) else []
    text = "\n".join(part.get("text") or "" for part in parts if part.get("type") == "text")
    for line in text.split("\n"):
        line = line.strip()
        if len(line) >= MIN_LINE:
            yield line


def read_paths(message):
    content = message.get("content")
    for part in content if isinstance(content, list) else []:
        if part.get("type") == "toolCall" and part.get("name") == "read":
            yield part["id"], str((part.get("arguments") or {}).get("path"))


def child_results(path, since):
    """Yield (time, agent, parent, model, tool, file, early, line) for a sub-agent's own tool results."""
    created, parent, model, child, rows = None, None, "?", False, []
    paths, requests = {}, 0
    for entry in entries(path):
        if entry.get("type") == "session":
            created = iso_time(entry["timestamp"])
            parent = entry.get("parentSession")
        elif entry.get("customType") == "system_prompt_basis":
            child = child or bool(entry["data"].get("childAgent"))
        message = entry.get("message") or {}
        model = message.get("model") or model
        if message.get("role") == "assistant":
            paths.update(read_paths(message))
            requests += created is None or iso_time(entry["timestamp"]) >= created
        if message.get("role") != "toolResult":
            continue
        when = iso_time(entry["timestamp"])
        if (created and when < created) or when < since:
            continue
        file = paths.get(message.get("toolCallId"))
        early = requests <= EARLY_REQUESTS
        rows.extend((when.timestamp(), model, message.get("toolName"), file, early, line) for line in result_lines(message))
    if child:
        for when, model, tool, file, early, line in rows:
            yield when, str(path), parent, model, tool, file, early, line


def count_shared(rows):
    counts = collections.defaultdict(collections.Counter)
    received = collections.defaultdict(dict)  # line -> agent -> (time, parent)
    readers = collections.Counter()
    shared_rows = []
    files = collections.defaultdict(lambda: [0, 0, set()])  # path -> sibling text, early part, agents
    for when, agent, parent, model, tool, file, early, line in rows:
        agents = received[line]
        if agent in agents:
            continue
        earlier = [parent_of for seen, parent_of in agents.values() if when - seen <= WINDOW]
        agents[agent] = (when, parent)
        readers[line] += 1
        if file:
            files[file][2].add(agent)
            if parent is not None and parent in earlier:
                files[file][0] += len(line)
                files[file][1] += len(line) * early
        for key in ((model, "all"), ("all", tool), ("all", "all")):
            counts[key]["text"] += len(line)
            if earlier:
                counts[key]["shared"] += len(line)
                counts[key]["siblings"] += len(line) if parent is not None and parent in earlier else 0
                shared_rows.append((key, line))
    for key, line in shared_rows:
        if readers[line] >= 5:
            counts[key]["top"] += len(line)
    return counts, files


def print_files(files, limit):
    total = sum(sibling for sibling, _, _ in files.values()) or 1
    print(f"\n{'siblings':>12} {'of all':>6} {'early':>6} {'agents':>6}  file")
    for file, (sibling, early, agents) in sorted(files.items(), key=lambda item: -item[1][0])[:limit]:
        print(f"{sibling:12,} {100 * sibling / total:5.1f}% {100 * early / (sibling or 1):5.0f}% {len(agents):6}  {file}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session folders")
    parser.add_argument("--since", required=True, type=iso_time, help="ISO time")
    parser.add_argument("--files", type=int, default=0, metavar="N", help="also list the N files that siblings share most")
    args = parser.parse_args()
    rows, agents = [], set()
    for path in newest_session_paths(args.roots):
        if path.stat().st_mtime < args.since.timestamp():
            continue
        found = list(child_results(path, args.since))
        agents.update(row[1] for row in found)
        rows.extend(found)
    rows.sort(key=lambda row: row[0])
    print(f"{len(agents)} sub-agents")
    print(f"{'model':16} {'tool':14} {'characters':>12} {'shared':>7} {'siblings':>8} {'top':>6}")
    counts, files = count_shared(rows)
    for (model, tool), count in sorted(counts.items(), key=lambda item: -item[1]["text"]):
        text = count["text"]
        if text >= 100_000:
            shares = [100 * count[name] / text for name in ("shared", "siblings", "top")]
            print(f"{model:16} {str(tool):14} {text:12,} {shares[0]:6.0f}% {shares[1]:7.0f}% {shares[2]:5.0f}%")
    if args.files:
        print_files(files, args.files)


if __name__ == "__main__":
    main()
