#!/usr/bin/env python3
"""Count next messages after ended turns and outcomes of Supervisor reviews.

Prints counts and times per project folder and model, no message text.
"""
import argparse
import collections
import json
import statistics
from datetime import datetime
from pathlib import Path


def seconds(first, second):
    start, end = (datetime.fromisoformat(value.replace("Z", "+00:00")) for value in (first, second))
    return (end - start).total_seconds()


def tool_calls(message):
    return [part for part in message.get("content") or [] if isinstance(part, dict) and part.get("type") == "toolCall"]


def read_entries(path):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if isinstance(entry, dict):
                yield entry


def review_status(data):
    message = data.get("message")
    if message == "Waiting for Supervisor…":
        return "start"
    if not data.get("reviewAt") or not isinstance(message, str):
        return None
    if message.startswith("Waiting:"):
        return "wait"
    if message.startswith("Goal review failed:"):
        return "failed"
    return None


def track_review(entry, supervisor, model, reviews):
    if supervisor:
        data = entry.get("details")
    elif entry.get("type") == "custom" and entry.get("customType") == "supervisor-status":
        data = entry.get("data")
    else:
        return
    display_id = data.get("displayId") if isinstance(data, dict) else None
    if not isinstance(display_id, str) or not display_id:
        return
    outcome = "continue" if supervisor else review_status(data)
    if outcome == "start":
        reviews.setdefault(display_id, (model, "unresolved/other"))
    elif outcome and display_id in reviews:
        start_model, previous = reviews[display_id]
        if previous != "continue":
            reviews[display_id] = (start_model, outcome)


def count_session(entries, since, record):
    ended = continued = None
    calls, model = 0, "-"
    review_model, reviews = "-", {}
    for entry in entries:
        message = entry.get("message") if isinstance(entry.get("message"), dict) else {}
        role = message.get("role")
        if role == "assistant":
            review_model = message.get("model") or review_model
        if (entry.get("timestamp") or "") < since:
            continue
        supervisor = entry.get("type") == "custom_message" and entry.get("customType") == "supervisor"
        track_review(entry, supervisor, review_model, reviews)
        if supervisor or role == "user":
            if continued:
                record(*continued, calls)
                continued = None
            if ended:
                follow = "supervisor" if supervisor else "message"
                result = (model, follow, seconds(ended, entry["timestamp"]))
                if supervisor:
                    continued, calls = result, 0
                else:
                    record(*result, None)
            ended = None
        elif role == "assistant":
            model = message.get("model") or model
            calls += sum(call.get("name") != "end_turn" for call in tool_calls(message))
            ended = entry["timestamp"] if message.get("stopReason") == "stop" and not tool_calls(message) else None
        elif role == "toolResult" and message.get("toolName") == "end_turn" and not message.get("isError"):
            ended = entry["timestamp"]
    if continued:
        record(*continued, calls)
    return reviews.values()


def newest_session_paths(root):
    newest = {}
    for path in root.rglob("*.jsonl"):
        mtime = path.stat().st_mtime_ns
        previous = newest.get(path.stem)
        if previous is None or mtime >= previous[0]:
            newest[path.stem] = (mtime, path)
    return (path for _, path in newest.values())


def print_reviews(reviews):
    outcomes = ("continue", "wait", "failed", "unresolved/other")
    print("\nSupervisor reviews")
    print(f"{'folder':24} {'model':22} {'reviews':>7}", *(f"{outcome:>17}" for outcome in outcomes))
    for (folder, model), counts in sorted(reviews.items()):
        print(
            f"{folder:24} {model[:22]:22} {sum(counts.values()):7}",
            *(f"{counts[outcome]:17}" for outcome in outcomes),
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="folder with session .jsonl files")
    parser.add_argument("--since", required=True, help="ISO time; count events from this time onward")
    options = parser.parse_args()
    times, few = collections.defaultdict(list), collections.Counter()
    reviews = collections.defaultdict(collections.Counter)
    for path in newest_session_paths(options.root):
        folder = path.parent.name[-24:]

        def record(model, follow, delay, calls):
            times[folder, model, follow].append(delay)
            few[folder, model, follow] += calls is not None and calls < 3

        for model, outcome in count_session(read_entries(path), options.since, record):
            reviews[folder, model][outcome] += 1
    print(f"{'folder':24} {'model':22} {'next':10} {'count':>5} {'median s':>8} {'p90 s':>7} {'<3 calls':>8}")
    for key, values in sorted(times.items(), key=lambda item: -len(item[1])):
        values.sort()
        print(f"{key[0]:24} {key[1][:22]:22} {key[2]:10} {len(values):5} {statistics.median(values):8.0f} {values[int(len(values) * 0.9)]:7.0f} {few[key]:8}")
    print_reviews(reviews)


if __name__ == "__main__":
    main()
