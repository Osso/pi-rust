#!/usr/bin/env python3
"""Count failed, truncated and slow tool calls in saved Pi transcripts.

First table, one line per tool: calls, failed calls, cut, hours, thousand characters of output, cap.
cut counts results with a "[Showing last " marker near the end or a "[The first … missing here" notice at the start. cap counts calls with
details.truncation.truncated set to true, not matchLimitReached or linesTruncated alone.
A call can count in both columns.

Second table: failure texts that occur at least --min times, with quoted text, paths and numbers
replaced, the count, the number of sessions and the newest entry ID. Third table: the Python names,
modules and programs that a failed call did not find. Fourth table: the 15 most common missing
class.attribute pairs in failed pyrun_eval results, counted once per pair per result.

A call counts only if both its start and its matching result are in the time window.
Without --since or --until, the window has no bounds.
"""

import argparse
import collections
import json
import pathlib
import re

from session_paths import iso_time, newest_session_paths

MISSING_NAME = re.compile(
    r"(NameError: name|No module named|ImportError: cannot import name|AttributeError: .* has no attribute) '([A-Za-z_][\w.]*)'"
)
MISSING_ATTRIBUTE = re.compile(r"AttributeError: '([^']+)' object has no attribute '([^']+)'")
MISSING_PROGRAM = re.compile(r"No such file or directory: '([a-z][a-z0-9._-]{1,30})'")
VARIABLE_TEXT = re.compile(r"""(["'`]).*?\1|\S*[/\\]\S*|\S*\d\S*""")
CUT_START = re.compile(r"\[The first \S+ of \S+(?: \(lines? [\d-]+\))? are missing here\.")
SCRIPT_POSITION = re.compile(r"\s*at script:\d+:\d+: ")


def read_messages(path, since, until):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if entry.get("type") != "message" or not entry.get("timestamp"):
                continue
            timestamp = iso_time(entry["timestamp"])
            if (since is None or timestamp >= since) and (until is None or timestamp < until):
                yield entry, timestamp


def result_text(message):
    return "".join(block.get("text", "") for block in message["content"] if block["type"] == "text")


def result_capped(message):
    details = message.get("details")
    if not isinstance(details, dict):
        return False
    truncation = details.get("truncation")
    return isinstance(truncation, dict) and truncation.get("truncated") is True


def failure_class(text):
    """The last line that says something, without the parts that differ between calls."""
    lines = [
        line.strip()
        for line in text.splitlines()
        if re.search("[A-Za-z]{3}", line) and not SCRIPT_POSITION.match(line)
    ]
    return VARIABLE_TEXT.sub("#", lines[-1])[:110] if lines else "(no text)"


def missing_names(text):
    for error, name in MISSING_NAME.findall(text):
        yield f"{error.split(':')[0]} {name}"
    for program in MISSING_PROGRAM.findall(text):
        yield f"file or program {program}"


def missing_attributes(text):
    for line in text.splitlines():
        match = MISSING_ATTRIBUTE.fullmatch(line.removeprefix("Error: ").partition("; it has: ")[0])
        if not match:
            continue
        class_name, attribute = match.groups()
        if class_name.isidentifier() and attribute.isidentifier():
            yield f"{class_name}.{attribute}"


def measure(path, since, until, tools, failures, missing, attributes):
    started = {}
    for entry, timestamp in read_messages(path, since, until):
        message = entry["message"]
        if message["role"] == "assistant":
            calls = [block["id"] for block in message["content"] if block["type"] == "toolCall"]
            started.update(dict.fromkeys(calls, timestamp))
        if message["role"] != "toolResult" or message["toolCallId"] not in started:
            continue
        text = result_text(message)
        name = message["toolName"]
        counts = tools[name]
        counts["calls"] += 1
        counts["failed"] += bool(message.get("isError"))
        counts["cut"] += "[Showing last " in text[-400:] or CUT_START.match(text) is not None
        counts["cap"] += result_capped(message)
        counts["seconds"] += (timestamp - started[message["toolCallId"]]).total_seconds()
        counts["characters"] += len(text)
        if message.get("isError"):
            failures[name, failure_class(text)].append((timestamp, path.stem[-36:], entry["id"]))
            missing.update(set(missing_names(text)))
            if name == "pyrun_eval":
                attributes.update(dict.fromkeys(missing_attributes(text), 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("roots", nargs="+", type=pathlib.Path, help="session directories, searched recursively")
    parser.add_argument("--since", type=iso_time, help="include entries at or after this ISO time (default zone UTC)")
    parser.add_argument("--until", type=iso_time, help="exclude entries at or after this ISO time (default zone UTC)")
    parser.add_argument(
        "--min", type=int, default=3, help="smallest count in the failure and missing item tables (default 3)"
    )
    options = parser.parse_args()

    tools = collections.defaultdict(collections.Counter)
    failures = collections.defaultdict(list)
    missing = collections.Counter()
    attributes = collections.Counter()
    for path in newest_session_paths(options.roots):
        measure(path, options.since, options.until, tools, failures, missing, attributes)

    print(f"{'tool':34}{'calls':>7}{'failed':>7}{'cut':>6}{'hours':>8}{'kchars':>8}{'cap':>6}")
    for name, counts in sorted(tools.items(), key=lambda item: -item[1]["calls"]):
        hours, kchars = counts["seconds"] / 3600, counts["characters"] // 1000
        print(
            f"{name:34}{counts['calls']:7}{counts['failed']:7}{counts['cut']:6}"
            f"{hours:8.2f}{kchars:8}{counts['cap']:6}"
        )
    print("\ncount sessions newest entry, tool: failure text")
    for (name, text), places in sorted(failures.items(), key=lambda item: -len(item[1])):
        if len(places) >= options.min:
            sessions = len({session for _, session, _ in places})
            _, session, entry = max(places)
            print(f"{len(places):5} {sessions:4} {session}:{entry} {name}: {text}")
    print("\ncount, not found")
    for name, count in missing.most_common(60):
        if count >= options.min:
            print(f"{count:5} {name}")
    print("\ncount, missing attribute (class.attribute)")
    for pair, count in attributes.most_common(15):
        if count >= options.min:
            print(f"{count:5} {pair}")


if __name__ == "__main__":
    main()
