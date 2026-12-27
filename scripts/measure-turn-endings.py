#!/usr/bin/env python3
"""Count how agent turns end in saved Pi transcripts. Prints numbers and entry IDs, never message text.

plain_then_end     a reply without a tool call, then a request that only calls end_turn
plain_then_work    a reply without a tool call, then a request that works on: ending there stops too early
plain_ends         a reply without a tool call that ended the turn
end_with_text      end_turn in the same message as full reply text
end_narrated       end_turn in the same message as a reply that arrived only as a summary
end_refused        end_turn calls that were refused
extra_cache_read   cached tokens read by the plain_then_end requests
"""

import argparse
import base64
import collections
import json
import pathlib


def is_narration(block):
    try:
        return b"narration" in base64.b64decode(block.get("thinkingSignature", "") + "===")
    except ValueError:
        return False


def read_messages(path, since):
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if entry.get("type") == "message" and entry.get("timestamp", "") >= since:
                yield entry["id"], entry["message"]


def tool_names(message):
    return [block["name"] for block in message["content"] if block["type"] == "toolCall"]


def has_text(message):
    return any(block["type"] == "text" and block["text"].strip() for block in message["content"])


def classify_plain_reply(following):
    if following is None or following["role"] != "assistant":
        return "plain_ends"
    return "plain_then_end" if tool_names(following) == ["end_turn"] else "plain_then_work"


def classify_end(message):
    if has_text(message):
        return "end_with_text"
    return "end_narrated" if any(map(is_narration, message["content"])) else None


def measure(path, since, counts, works_on):
    messages = list(read_messages(path, since))
    for index, (entry_id, message) in enumerate(messages):
        following = messages[index + 1][1] if index + 1 < len(messages) else None
        if message["role"] == "toolResult" and message.get("toolName") == "end_turn" and message.get("isError"):
            counts["(all)"]["end_refused"] += 1
        if message["role"] != "assistant" or message.get("stopReason") in ("error", "aborted", "length"):
            continue
        model = counts[message.get("model", "?")]
        names = tool_names(message)
        if not names and has_text(message):
            kind = classify_plain_reply(following)
            model[kind] += 1
            if kind == "plain_then_end":
                model["extra_cache_read"] += following.get("usage", {}).get("cacheRead", 0)
            elif kind == "plain_then_work":
                works_on.append(f"{path.stem} {entry_id} {tool_names(following)}")
        elif "end_turn" in names and (kind := classify_end(message)):
            model[kind] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sessions", type=pathlib.Path, nargs="+", help="session directories, searched recursively")
    parser.add_argument("--since", default="", help="ignore entries before this ISO time")
    parser.add_argument("--list", action="store_true", help="also list the plain_then_work entries")
    arguments = parser.parse_args()
    counts = collections.defaultdict(collections.Counter)
    works_on = []
    files = [path for root in arguments.sessions for path in root.rglob("*.jsonl") if ".pi-move-" not in str(path)]
    for path in files:
        measure(path, arguments.since, counts, works_on)
    print(f"{len(files)} files")
    for model, numbers in sorted(counts.items()):
        print(model, dict(sorted(numbers.items())))
    if arguments.list:
        print("\n".join(works_on))


if __name__ == "__main__":
    main()
