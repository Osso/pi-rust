#!/usr/bin/env python3
"""Show what sleeping and polling tool calls (pyrun_eval, bash) wait for and what they cost.

Reads session transcripts only. Prints counts, hours and token sums, never command text.
Cost is in input-token equivalents: input 1, cache write 1.25, cache read 0.1, output 5.
"""

import argparse
import collections
import datetime
import json
import pathlib
import re
import statistics

from session_paths import newest_session_pairs

POLL = re.compile(r"\bsleep\s*\(|\bsleep\s+[\d$]|['\"]sleep['\"]")
TARGETS = [
    ("detached job log", r"detached-jobs|pi-pyrun-|output\.log"),
    ("agents or sessions", r"pi\.agents|list_agents|agent_viewer|agents/|\.jsonl|control\.sqlite"),
    ("merge gate or CI", r"\bgate\b|merge[-_ ]?gate|\bgh\b|github|workflow|pipeline"),
    ("deploy result", r"deploy"),
    ("process", r"pgrep|/proc/|\bps\b|\.poll\(|kill\b|systemctl"),
    ("game or display", r"screenshot|niri|xdotool|window|wine|\.exe"),
    ("network or browser", r"http|curl|socket|browser"),
    ("log file", r"\.log\b|\btail\b"),
    ("other file", r"exists\(|read_text|\bstat\b"),
]


def parse_time(text):
    return datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))


def target_of(code):
    return next((name for name, pattern in TARGETS if re.search(pattern, code, re.I)), "nothing named")


def request_cost(usage):
    weights = {"input": 1, "cacheWrite": 1.25, "cacheRead": 0.1, "output": 5}
    return sum((usage.get(key) or 0) * weight for key, weight in weights.items())


def tool_calls(message):
    return [b for b in message.get("content") or [] if isinstance(b, dict) and b.get("type") == "toolCall"]


def is_poll(call):
    arguments = call.get("arguments") or {}
    code = {"pyrun_eval": "code", "bash": "command"}.get(call.get("name"))
    return bool(code and POLL.search(str(arguments.get(code, ""))))


def messages(path, since):
    with path.open(errors="replace") as lines:
        for line in lines:
            if '"message"' not in line:
                continue
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if entry.get("type") == "message" and parse_time(entry["timestamp"]) >= since:
                yield entry


class Totals:
    def __init__(self):
        self.requests, self.cost = 0, 0.0
        self.poll_requests, self.poll_cost = 0, 0.0
        self.repeated, self.repeated_cost = 0, 0.0
        self.targets = collections.defaultdict(list)
        self.seen = set()

    def add_session(self, path, since):
        started, previous_was_poll = {}, False
        for entry in messages(path, since):
            message = entry["message"]
            if message.get("role") == "assistant" and entry["id"] not in self.seen:
                self.seen.add(entry["id"])
                polls = [call for call in tool_calls(message) if is_poll(call)]
                self.add_request(request_cost(message.get("usage") or {}), bool(polls), previous_was_poll)
                previous_was_poll = bool(polls)
                for call in polls:
                    started[call["id"]] = (parse_time(entry["timestamp"]), target_of(json.dumps(call["arguments"])))
            elif message.get("toolCallId") in started:
                start, target = started.pop(message["toolCallId"])
                self.targets[target].append((parse_time(entry["timestamp"]) - start).total_seconds())

    def add_request(self, cost, polls, previous_was_poll):
        self.requests += 1
        self.cost += cost
        if polls:
            self.poll_requests += 1
            self.poll_cost += cost
            if previous_was_poll:
                self.repeated += 1
                self.repeated_cost += cost

    def print(self, name):
        share = 100 * self.poll_cost / self.cost if self.cost else 0
        print(f"\n{name}: {self.requests} requests, {self.cost / 1e6:.1f}M token equivalents")
        print(f"  with a poll: {self.poll_requests} requests, {self.poll_cost / 1e6:.1f}M ({share:.1f} %), "
              f"directly after another poll: {self.repeated}, {self.repeated_cost / 1e6:.1f}M")
        for target, times in sorted(self.targets.items(), key=lambda row: -sum(row[1])):
            print(f"  {target:22}{len(times):7} calls{sum(times) / 3600:8.1f} h, median {statistics.median(times):6.0f} s")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session folders to read, one result for each")
    parser.add_argument("--since", required=True, help="first day, YYYY-MM-DD (UTC)")
    options = parser.parse_args()
    since = parse_time(options.since + "T00:00:00+00:00")
    paths_by_root = {root: [] for root in options.roots}
    for root, path in newest_session_pairs(options.roots):
        paths_by_root[root].append(path)
    for root, paths in paths_by_root.items():
        totals = Totals()
        for path in paths:
            if path.stat().st_mtime >= since.timestamp():
                totals.add_session(path, since)
        if totals.requests:
            totals.print(root)


if __name__ == "__main__":
    main()
