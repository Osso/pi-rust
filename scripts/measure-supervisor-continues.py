#!/usr/bin/env python3
"""Count what follows the end of a turn: a Supervisor continuation or a user-role message.

Prints counts and times per project folder and model, no message text.
"""
import argparse, collections, json
from datetime import datetime
from pathlib import Path


def seconds(first, second):
    start, end = (datetime.fromisoformat(value.replace("Z", "+00:00")) for value in (first, second))
    return (end - start).total_seconds()


def tool_calls(message):
    return [part for part in message.get("content") or [] if isinstance(part, dict) and part.get("type") == "toolCall"]


def read_entries(path, since):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if isinstance(entry, dict) and (entry.get("timestamp") or "") >= since:
                yield entry


def count_session(entries, record):
    ended = continued = None
    calls, model = 0, "-"
    for entry in entries:
        message = entry.get("message") if isinstance(entry.get("message"), dict) else {}
        role = message.get("role")
        supervisor = entry.get("type") == "custom_message" and entry.get("customType") == "supervisor"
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="folder with session .jsonl files")
    parser.add_argument("--since", required=True, help="ISO time; older entries are ignored")
    options = parser.parse_args()
    times, few = collections.defaultdict(list), collections.Counter()
    for path in options.root.rglob("*.jsonl"):
        def record(model, follow, delay, calls, folder=path.parent.name[-24:]):
            times[folder, model, follow].append(delay)
            few[folder, model, follow] += calls is not None and calls < 3
        count_session(read_entries(path, options.since), record)
    print(f"{'folder':24} {'model':22} {'next':10} {'count':>5} {'median s':>8} {'p90 s':>7} {'<3 calls':>8}")
    for key, values in sorted(times.items(), key=lambda item: -len(item[1])):
        values.sort()
        print(f"{key[0]:24} {key[1][:22]:22} {key[2]:10} {len(values):5} {values[len(values) // 2]:8.0f} {values[int(len(values) * 0.9)]:7.0f} {few[key]:8}")


if __name__ == "__main__":
    main()
