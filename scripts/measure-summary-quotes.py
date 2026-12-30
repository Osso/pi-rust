#!/usr/bin/env python3
"""Measure how long a user's own words survive repeated compaction.

A quote is quoted text of at least 25 characters in a compaction summary that also occurs in an
earlier user message of the same session. Prints counts per period, never text (see --list).
"""
import argparse
import json
import re
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path

QUOTE = re.compile(r'["“]([^"“”\n]{25,600})["”]')
STEPS = (1, 2, 3, 5, 10)


def parse_time(text):
    time = datetime.fromisoformat(text.replace("Z", "+00:00"))
    return time if time.tzinfo else time.replace(tzinfo=timezone.utc)


def normalize(text):
    return re.sub(r"\s+", " ", text.replace("’", "'").replace("‘", "'")).strip().lower()


def message_text(message):
    content = message.get("content") or ""
    if isinstance(content, str):
        return content
    return " ".join(block.get("text") or "" for block in content if block.get("type") == "text")


def read_summaries(path):
    """Yields (time, summary, user text so far) for each compaction."""
    user_text, summaries = "", []
    with path.open(errors="replace") as lines:
        for line in lines:
            if '"compaction"' not in line and '"user"' not in line:
                continue
            try:
                entry = json.loads(line)
            except json.JSONDecodeError:
                continue
            message = entry.get("message") or {}
            if message.get("role") == "user":
                user_text += "\n" + normalize(message_text(message))
            elif entry.get("type") == "compaction":
                summary = normalize(entry.get("summary") or "")
                summaries.append((parse_time(entry["timestamp"]), entry.get("summary") or "", summary, user_text))
    return summaries


def user_quotes(summary, user_text):
    return {quote for quote in map(normalize, QUOTE.findall(summary)) if quote in user_text}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sessions", nargs="+", type=Path, help="session directories, searched recursively")
    parser.add_argument("--split", type=parse_time, required=True, help="ISO time that separates before from after")
    parser.add_argument("--since", type=parse_time, help="ignore summaries before this ISO time")
    parser.add_argument("--list", action="store_true", help="also print each quote missing from the next summary")
    args = parser.parse_args()

    survived = {period: defaultdict(lambda: [0, 0]) for period in ("before", "after")}
    counts = {period: [0, 0] for period in survived}
    for root in args.sessions:
        for path in root.rglob("*.jsonl"):
            if "detached-jobs" in path.parts:
                continue
            summaries = [entry for entry in read_summaries(path) if not args.since or entry[0] >= args.since]
            seen = set()
            for index, (time, summary, _, user_text) in enumerate(summaries):
                period = "after" if time >= args.split else "before"
                quotes = user_quotes(summary, user_text)
                counts[period][0] += 1
                counts[period][1] += len(quotes)
                for quote in quotes - seen:
                    for step in STEPS:
                        later = summaries[index + step : index + step + 1]
                        if later and (later[0][0] >= args.split) == (period == "after"):
                            survived[period][step][1] += 1
                            survived[period][step][0] += quote in later[0][2]
                            if args.list and step == 1 and quote not in later[0][2]:
                                print(path.name[-41:-33], later[0][0].isoformat()[:16], quote[:200])
                seen |= quotes
    for period, (summaries, quotes) in counts.items():
        steps = "  ".join(f"+{step}: {kept}/{total}" for step, (kept, total) in sorted(survived[period].items()))
        print(f"{period}: {summaries} summaries, {quotes} quotes; new quote still verbatim after n summaries: {steps}")


if __name__ == "__main__":
    main()
