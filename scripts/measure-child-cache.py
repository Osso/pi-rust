#!/usr/bin/env python3
"""Measure how well sub-agents use the provider's prompt cache, per model.

Reads session transcripts only. Prints model names and token counts, never text.
A first request hits when it reads at least 5,000 tokens from the cache.
A later request loses the cache when it reads over 5,000 tokens less than the previous request held.
Messages copied from a parent session are skipped; a compaction starts a new comparison.
"""

import argparse
import collections
import json
import pathlib

from session_paths import iso_time, newest_session_paths

THRESHOLD = 5000


def entries(path):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                yield json.loads(line)
            except ValueError:
                continue


def child_requests(path):
    """Return the session's own (model, paid, cached, total) requests, None for a compaction; [] for a main session."""
    child, created, requests = False, None, []
    for entry in entries(path):
        if entry.get("type") == "session":
            created = iso_time(entry["timestamp"])
        elif entry.get("customType") == "system_prompt_basis":
            child = child or bool(entry["data"].get("childAgent"))
        elif entry.get("type") == "compaction":
            requests.append(None)
        message = entry.get("message") or {}
        usage = message.get("usage")
        if message.get("role") != "assistant" or not usage:
            continue
        if created is not None and iso_time(entry["timestamp"]) < created:
            continue
        cached = usage.get("cacheRead") or 0
        paid = (usage.get("input") or 0) + (usage.get("cacheWrite") or 0)
        if paid + cached:
            requests.append((message.get("model"), paid, cached, paid + cached))
    return requests if child else []


def add_session(models, requests):
    previous, first = None, True
    for request in requests:
        if request is None:
            previous = None
            continue
        model, paid, cached, total = request
        counts = models[model]
        counts["paid"] += paid
        if first:
            counts["sessions"] += 1
            counts["first_hits"] += cached >= THRESHOLD
            counts["first_paid"] += paid
        elif previous is not None:
            counts["later"] += 1
            if previous - cached > THRESHOLD:
                counts["losses"] += 1
                counts["lost"] += min(previous - cached, paid)
        previous, first = total, False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session directories")
    parser.add_argument("--since", required=True, type=iso_time, help="inclusive ISO start of the session")
    parser.add_argument("--until", type=iso_time, help="exclusive ISO end of the session start")
    options = parser.parse_args()
    models = collections.defaultdict(collections.Counter)
    for path in newest_session_paths(options.roots):
        header = next(entries(path), {})
        if header.get("type") != "session":
            continue
        created = iso_time(header["timestamp"])
        if created < options.since or (options.until is not None and created >= options.until):
            continue
        add_session(models, child_requests(path))
    columns = ("sessions", "first_hits", "first_paid", "later", "losses", "lost", "paid")
    print("model", *columns)
    for model, counts in sorted(models.items(), key=lambda item: -item[1]["paid"]):
        print(model, *(counts[column] for column in columns))


if __name__ == "__main__":
    main()
