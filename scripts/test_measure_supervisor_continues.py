from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-supervisor-continues.py")
BASE_TIME = datetime(2026, 12, 29, tzinfo=timezone.utc)
REVIEW_AT = (BASE_TIME + timedelta(minutes=55)).isoformat()


def assistant(model):
    return {
        "type": "message",
        "message": {"role": "assistant", "model": model, "stopReason": "stop"},
    }


def status(message, display_id=None, *, scheduled=False):
    data = {"message": message}
    if display_id is not None:
        data["displayId"] = display_id
    if scheduled:
        data["reviewAt"] = REVIEW_AT
    return {"type": "custom", "customType": "supervisor-status", "data": data}


def start(display_id=None):
    return status("Waiting for Supervisor…", display_id)


def continuation(display_id):
    return {
        "type": "custom_message",
        "customType": "supervisor",
        "content": "PRIVATE instructions",
        "display": False,
        "details": {"displayId": display_id},
    }


def write_session(path, entries):
    path.parent.mkdir(exist_ok=True)
    with path.open("w", encoding="utf-8") as lines:
        for index, entry in enumerate(entries):
            timestamp = (BASE_TIME + timedelta(seconds=index)).isoformat()
            lines.write(json.dumps(dict(entry, timestamp=timestamp)) + "\n")


class SupervisorReport(unittest.TestCase):
    def test_reports_next_messages_and_review_outcomes_from_newest_copies(self):
        entries = [
            assistant("opus"),
            start("before-cutoff"),
            status("Waiting: PRIVATE early wait", "before-cutoff", scheduled=True),
            start("prior-model"),
            assistant("opus"),
            start("continued"),
            start("continued"),
            continuation("continued"),
            assistant("opus"),
            start("wait"),
            status("Waiting: PRIVATE raw wait", "wait"),
            assistant("sonnet"),
            status("Waiting: PRIVATE scheduled wait", "wait", scheduled=True),
            status("Waiting: PRIVATE scheduled wait", "wait", scheduled=True),
            start("failed"),
            status("Goal review failed: PRIVATE raw failure", "failed"),
            status("Goal review failed: PRIVATE scheduled failure", "failed", scheduled=True),
            status("Goal review failed: PRIVATE scheduled failure", "failed", scheduled=True),
            start("raw-wait"),
            status("Waiting: PRIVATE unscheduled wait", "raw-wait"),
            continuation("different-id"),
            start("raw-failure"),
            status("Goal review failed: PRIVATE unscheduled failure", "raw-failure"),
            start(),
            status("Waiting: No agent wake", scheduled=True),
        ]
        user_message = {"type": "message", "message": {"role": "user", "content": "PRIVATE user message"}}
        other_entries = [
            assistant("opus"),
            assistant("opus"),
            assistant("opus"),
            start("other-wait"),
            status("Waiting: PRIVATE other folder", "other-wait", scheduled=True),
            user_message,
            assistant("opus"),
            user_message,
        ]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            newest = root / "project" / "session.jsonl"
            older = root / ".pi-move-old" / newest.name
            write_session(newest, entries)
            write_session(older, entries[:7])
            write_session(root / "other" / "other-session.jsonl", other_entries)
            os.utime(older, (10, 10))
            os.utime(newest, (20, 20))
            since = (BASE_TIME + timedelta(seconds=2)).isoformat()
            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(root), "--since", since],
                check=True,
                capture_output=True,
                text=True,
            )

        self.assertEqual(result.stderr, "")
        next_messages, reviews = result.stdout.strip().split("\n\n")
        header, *rows = [" ".join(line.split()) for line in next_messages.splitlines()]
        self.assertEqual(header, "folder model next count median s p90 s <3 calls")
        self.assertCountEqual(
            rows,
            [
                "project opus supervisor 1 3 3 1",
                "project sonnet supervisor 1 9 9 1",
                "other opus message 2 2 3 0",
            ],
        )
        self.assertEqual(
            [" ".join(line.split()) for line in reviews.splitlines()],
            [
                "Supervisor reviews",
                "folder model reviews continue wait failed unresolved/other",
                "other opus 1 0 1 0 0",
                "project opus 3 1 1 0 1",
                "project sonnet 3 0 0 1 2",
            ],
        )
