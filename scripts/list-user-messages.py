#!/usr/bin/env python3
"""List the messages that the user typed in main sessions, to find what they had to correct.

Prints message text: run it where the reader may see these sessions, and do not store the output.
Messages from other sessions, agents and jobs are left out, and so are child sessions. Each message has one header line:

time  session  entry ID  state=STATE  calls=N  model=MODEL

STATE is how the agent stood when the message arrived:
first        no agent message before it
interrupted  the agent's last message was aborted
working      the agent's last message called tools other than end_turn
finished     the agent had ended its turn
calls=N counts the agent's tool calls since the user's previous message.
"""

import argparse
import json
import pathlib


def text_of(content):
    if isinstance(content, str):
        return content
    return "\n".join(block.get("text", "") for block in content if block["type"] == "text")


def read_main_session(path):
    """Yields the message entries of a main session; nothing for a child session."""
    with path.open(errors="replace") as lines:
        for line in lines:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if entry.get("type") == "session" and entry.get("parentSession"):
                return
            if entry.get("type") == "message":
                yield entry


def agent_state(message, names):
    if message is None:
        return "first"
    if message.get("stopReason") == "aborted":
        return "interrupted"
    return "working" if names and "end_turn" not in names else "finished"


def list_messages(path, since, width):
    last, names, calls = None, [], 0
    for entry in read_main_session(path):
        message = entry["message"]
        if message["role"] == "assistant":
            last = message
            names = [block["name"] for block in message["content"] if block["type"] == "toolCall"]
            calls += len(names)
        if message["role"] != "user" or message.get("inputSource") == "extension":
            continue
        text = " ".join(text_of(message["content"]).split())
        if not text or text.startswith("From: - "):
            continue
        if entry.get("timestamp", "") >= since:
            model = last.get("model") if last else None
            header = f"state={agent_state(last, names)}  calls={calls}  model={model}"
            yield f"{entry['timestamp']}  {path.stem[-36:]}  {entry['id']}  {header}\n    {text[:width]}"
        calls = 0


def newest_copies(paths):
    """One file per session: a moved project can hold a second copy in a .pi-move-* directory."""
    return list({path.stem: path for path in sorted(paths, key=lambda path: path.stat().st_mtime)}.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sessions", type=pathlib.Path, nargs="+", help="session directories, searched recursively")
    parser.add_argument("--since", default="", help="ignore messages before this ISO time")
    parser.add_argument("--width", type=int, default=400, help="longest printed message text (default: 400)")
    arguments = parser.parse_args()
    files = newest_copies(path for root in arguments.sessions for path in root.rglob("*.jsonl"))
    found = sorted(line for path in files for line in list_messages(path, arguments.since, arguments.width))
    print("\n".join(found))
    print(f"{len(found)} messages in {len(files)} files")


if __name__ == "__main__":
    main()
