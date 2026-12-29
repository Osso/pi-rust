#!/usr/bin/env python3
"""Count how agent turns end in saved Pi transcripts. Prints numbers and entry IDs, never message text.

Each line is one session kind and model. Kinds: child (has a parent session), main, main+goal (a goal was active).

plain_then_end     a reply without a tool call, then a request that only calls end_turn
plain_then_plain   a reply without a tool call, then another message without a tool call
plain_then_work    a reply without a tool call, then a request that calls other tools: ending there stops too early
plain_ends         a reply without a tool call that ended the turn
end_with_text      end_turn in the same message as full reply text
end_narrated       end_turn in the same message as a reply that arrived only as a summary
end_refused        end_turn calls that were refused
extra_cache_read   cached tokens read by the plain_then_end requests
first_plain_*      same plain categories, first observed plain reply per user or Supervisor turn only
"""

import argparse
import base64
import collections
from datetime import datetime, timezone
import json
import pathlib
import re

from session_paths import newest_session_paths


WRAPPED_END_TURN = re.compile(r"(?:print\()?\s*pi\.tools\.call\(\s*['\"]end_turn['\"].*", re.DOTALL)
GOAL_KINDS = {"goal_context": "main+goal", "goal_ended": "main"}


def is_narration(block):
    try:
        return b"narration" in base64.b64decode(block.get("thinkingSignature", "") + "===")
    except ValueError:
        return False


def iso_time(text):
    value = datetime.fromisoformat(text.replace("Z", "+00:00"))
    return value if value.tzinfo else value.replace(tzinfo=timezone.utc)


def read_messages(path, since, until):
    """Yields each message with its entry ID and the kind of session it belongs to at that point."""
    kind = "main"
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if entry.get("type") == "session" and entry.get("parentSession"):
                kind = "child"
            elif kind != "child" and entry.get("customType") in GOAL_KINDS:
                kind = GOAL_KINDS[entry["customType"]]
            if since or until:
                if not entry.get("timestamp"):
                    continue
                timestamp = iso_time(entry["timestamp"])
                if (since and timestamp < since) or (until and timestamp >= until):
                    continue
            if entry.get("type") == "message":
                yield entry["id"], entry["message"], kind
            elif entry.get("type") == "custom_message" and entry.get("customType") == "supervisor":
                # The Supervisor started another turn. Its work was not an automatic extra request.
                yield entry["id"], {"role": "supervisor"}, kind


def tool_name(call):
    """The called tool; a pyrun_eval that only wraps end_turn counts as end_turn."""
    code = str(call.get("arguments", {}).get("code", ""))
    return "end_turn" if WRAPPED_END_TURN.fullmatch(code.strip()) else call["name"]


def tool_names(message):
    return [tool_name(block) for block in message["content"] if block["type"] == "toolCall"]


def count_later_calls(messages, index):
    """Tool calls other than end_turn after this message and before the next user or Supervisor message."""
    count = 0
    for _, message, _ in messages[index + 1 :]:
        if message["role"] in ("user", "supervisor"):
            break
        if message["role"] == "assistant":
            count += sum(name != "end_turn" for name in tool_names(message))
    return count


def has_text(message):
    return any(block["type"] == "text" and block["text"].strip() for block in message["content"])


def classify_plain_reply(following):
    if following is None or following["role"] != "assistant":
        return "plain_ends"
    names = tool_names(following)
    if not names:
        return "plain_then_plain"
    return "plain_then_end" if names == ["end_turn"] else "plain_then_work"


def classify_end(message):
    if has_text(message):
        return "end_with_text"
    return "end_narrated" if any(map(is_narration, message["content"])) else None


def measure(path, since, counts, works_on, until=None):
    messages = list(read_messages(path, since, until))
    first_plain = True
    for index, (entry_id, message, session_kind) in enumerate(messages):
        if message["role"] in ("user", "supervisor"):
            first_plain = True
        following = messages[index + 1][1] if index + 1 < len(messages) else None
        if message["role"] == "toolResult" and message.get("toolName") == "end_turn" and message.get("isError"):
            counts[session_kind, "(all)"]["end_refused"] += 1
        if message["role"] != "assistant" or message.get("stopReason") in ("error", "aborted", "length"):
            continue
        model = counts[session_kind, message.get("model", "?")]
        names = tool_names(message)
        if not names and has_text(message):
            kind = classify_plain_reply(following)
            model[kind] += 1
            if first_plain:
                model[f"first_{kind}"] += 1
                first_plain = False
            if kind == "plain_then_end":
                model["extra_cache_read"] += following.get("usage", {}).get("cacheRead", 0)
            elif kind == "plain_then_work":
                works_on.append(
                    f"{path.stem} {entry_id} {session_kind} {message.get('model')} "
                    f"calls={count_later_calls(messages, index)} {tool_names(following)}"
                )
        elif "end_turn" in names and (kind := classify_end(message)):
            model[kind] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sessions", type=pathlib.Path, nargs="+", help="session directories, searched recursively")
    parser.add_argument("--since", type=iso_time, help="include entries from this ISO time (default zone UTC)")
    parser.add_argument("--until", type=iso_time, help="exclude entries at or after this ISO time (default zone UTC)")
    parser.add_argument("--list", action="store_true", help="also list the plain_then_work entries with their number of later tool calls")
    arguments = parser.parse_args()
    counts = collections.defaultdict(collections.Counter)
    works_on = []
    files = newest_session_paths(arguments.sessions)
    for path in files:
        measure(path, arguments.since, counts, works_on, arguments.until)
    print(f"{len(files)} files")
    for (session_kind, model), numbers in sorted(counts.items()):
        print(session_kind, model, dict(sorted(numbers.items())))
    if arguments.list:
        print("\n".join(works_on))


if __name__ == "__main__":
    main()
