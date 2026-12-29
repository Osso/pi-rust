#!/usr/bin/env python3
"""Group failed browser-cli tool calls by subcommand and by the program's own error line.

Prints counts and masked error lines (paths, URLs, numbers and quoted text removed), no page content.
"""
import argparse, collections, json, re
from pathlib import Path

from session_paths import iso_time, newest_session_paths

FAILED = re.compile(r"browser-cli command (\d+) exited with code (\S+)")


def mask(line):
    line = re.sub(r"https?://\S+", "<url>", line)
    line = re.sub(r"\"[^\"]*\"|'[^']*'|`[^`]*`", "<quoted>", line)
    line = re.sub(r"/\S+", "<path>", line)
    line = re.sub(r"\S+@\S+", "<address>", line)
    line = re.sub(r"\b[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\b", "<id>", line)
    return re.sub(r"\d+", "#", line)[:140]


def failure(arguments, text):
    match = FAILED.search(text)
    if not match:
        return "-", error_text([line for line in text.split("\n") if line.strip()])
    commands = arguments.get("commands") or []
    index = int(match[1]) - 1
    argv = commands[index] if index < len(commands) else []
    words = [word for word in argv if not word.startswith("-")]
    before = [line for line in text[: match.start()].split("\n") if line.strip()]
    return (words[0] if words else "-"), error_text(before)


def error_text(lines):
    """The program's error with its causes, which follow it on indented lines."""
    start = max((index for index, line in enumerate(lines) if line.startswith("Error:")), default=len(lines) - 1)
    return " | ".join(mask(line.strip()) for line in lines[max(start, 0) :][:4]) or "(no output)"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path, help="folders with session .jsonl files")
    parser.add_argument("--since", type=iso_time, help="include entries from this ISO time (default zone UTC)")
    options = parser.parse_args()
    total, groups, sessions, days = 0, collections.Counter(), collections.defaultdict(set), collections.defaultdict(set)
    for path in newest_session_paths(options.roots):
        calls = {}
        with path.open(errors="replace") as lines:
            for line in lines:
                if "browser-cli" not in line:
                    continue
                try:
                    entry = json.loads(line)
                except ValueError:
                    continue
                timestamp = entry.get("timestamp")
                if options.since is not None and (not timestamp or iso_time(timestamp) < options.since):
                    continue
                message = entry.get("message") or {}
                content = [part for part in message.get("content") or [] if isinstance(part, dict)]
                if message.get("role") == "assistant":
                    calls.update({part["id"]: part.get("arguments") or {} for part in content if part.get("type") == "toolCall"})
                elif message.get("role") == "toolResult" and message.get("toolName") == "browser-cli":
                    total += 1
                    if message.get("isError"):
                        text = "\n".join(part.get("text", "") for part in content)
                        key = failure(calls.get(message.get("toolCallId"), {}), text)
                        groups[key] += 1
                        sessions[key].add(path.name)
                        days[key].add(entry["timestamp"][5:10])
    print(f"calls {total}, failed {sum(groups.values())}")
    for (command, line), count in groups.most_common(40):
        print(f"{count:5} {len(sessions[command, line]):4}  {command:14} {line}  [{min(days[command, line])}..{max(days[command, line])}]")


if __name__ == "__main__":
    main()
