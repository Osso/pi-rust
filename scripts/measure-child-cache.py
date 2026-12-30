#!/usr/bin/env python3
"""Measure how well sub-agents use the provider's prompt cache, per model.

Reads session transcripts only. Prints model names and token counts, never text.
A first request hits when it reads at least 5,000 tokens from the cache.
A later request loses the cache when it reads over 5,000 tokens less than the previous request held.
Messages copied from a parent session are skipped; a compaction starts a new comparison.
"compacted" counts the first requests after a compaction, "compacted_paid" their paid tokens.
"changed" counts losses where Pi sent another system prompt, tools or reasoning level than before.
The second table groups later requests by the wait since the previous answer was saved.
The third table counts all losses per 10 minutes (UTC): many sessions at the same time point to a common cause.
"""

import argparse
import collections
import json
import pathlib
from datetime import datetime, timezone

from session_paths import iso_time, newest_session_paths

THRESHOLD = 5000
WAITS = ((60, "<1m"), (300, "1-5m"), (600, "5-10m"), (1800, "10-30m"), (3600, "30-60m"), (float("inf"), ">1h"))


def entries(path):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                yield json.loads(line)
            except ValueError:
                continue


def child_requests(path):
    """Return the session's own (model, paid, cached, total, start, end, prefix) requests, None for a compaction; [] for a main session."""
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
            end = iso_time(entry["timestamp"]).timestamp()
            start = message["timestamp"] / 1000 if "timestamp" in message else end
            requests.append((message.get("model"), paid, cached, paid + cached, start, end, message.get("requestPrefixHash")))
    return requests if child else []


def wait_label(seconds):
    return next(label for limit, label in WAITS if seconds < limit)


def ten_minutes(seconds):
    return datetime.fromtimestamp(seconds // 600 * 600, timezone.utc).strftime("%m-%dT%H:%M")


def add_session(models, waits, losses, session, requests):
    previous, previous_end, previous_prefix, first = None, None, None, True
    for request in requests:
        if request is None:
            previous = None
            continue
        model, paid, cached, total, start, end, prefix = request
        counts = models[model]
        counts["paid"] += paid
        if first:
            counts["sessions"] += 1
            counts["first_hits"] += cached >= THRESHOLD
            counts["first_paid"] += paid
        elif previous is None:
            counts["compacted"] += 1
            counts["compacted_paid"] += paid
        else:
            lost = min(previous - cached, paid) if previous - cached > THRESHOLD else 0
            for group in (counts, waits[model, wait_label(start - previous_end)]):
                group["later"] += 1
                group["losses"] += lost > 0
                group["lost"] += lost
            if lost:
                counts["changed"] += prefix != previous_prefix
                losses.append((start, session, model, previous, cached, paid, lost))
        previous, previous_end, previous_prefix, first = total, end, prefix, False


def print_loss_times(losses):
    slots = collections.defaultdict(list)
    for loss in losses:
        slots[ten_minutes(loss[0])].append(loss)
    print("\ntime losses sessions lost")
    for slot, group in sorted(slots.items()):
        print(slot, len(group), len({session for _, session, *_ in group}), sum(loss[-1] for loss in group))


def print_each_loss(losses):
    print("\nrequest_start model held_before cached paid")
    for start, _, model, held, cached, paid, _ in sorted(losses):
        moment = datetime.fromtimestamp(start, timezone.utc).isoformat(timespec="milliseconds")
        print(moment.replace("+00:00", "Z"), model, held, cached, paid)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session directories")
    parser.add_argument("--since", required=True, type=iso_time, help="inclusive ISO start of the session")
    parser.add_argument("--until", type=iso_time, help="exclusive ISO end of the session start")
    parser.add_argument("--losses", action="store_true", help="also list the exact time of each loss")
    options = parser.parse_args()
    models = collections.defaultdict(collections.Counter)
    waits = collections.defaultdict(collections.Counter)
    losses, session = [], 0
    for path in newest_session_paths(options.roots):
        header = next(entries(path), {})
        if header.get("type") != "session":
            continue
        created = iso_time(header["timestamp"])
        if created < options.since or (options.until is not None and created >= options.until):
            continue
        session += 1
        add_session(models, waits, losses, session, child_requests(path))
    columns = ("sessions", "first_hits", "first_paid", "later", "losses", "changed", "lost", "compacted", "compacted_paid", "paid")
    print("model", *columns)
    for model, counts in sorted(models.items(), key=lambda item: -item[1]["paid"]):
        print(model, *(counts[column] for column in columns))
    print("\nmodel wait later losses lost")
    for model in sorted(models, key=lambda name: -models[name]["paid"]):
        for _, label in WAITS:
            counts = waits.get((model, label))
            if counts:
                print(model, label, counts["later"], counts["losses"], counts["lost"])
    print_loss_times(losses)
    if options.losses:
        print_each_loss(losses)


if __name__ == "__main__":
    main()
