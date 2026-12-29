from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-polls.py")
START = datetime(2026, 12, 28, tzinfo=timezone.utc)
PRIVATE_TEXT = {"type": "text", "text": "PRIVATE transcript text"}


def call(call_id, name="wait_agent", **arguments):
    return {"type": "toolCall", "id": call_id, "name": name, "arguments": arguments}


def assistant(*content):
    return {"role": "assistant", "content": content}


def result(call_id, **fields):
    return {"role": "toolResult", "toolName": "wait_agent", "toolCallId": call_id,
            "isError": False, "content": [], **fields}


def write_session(path, entries, *, id_prefix=None):
    id_prefix = path.stem if id_prefix is None else id_prefix
    with path.open("w", encoding="utf-8") as log:
        for index, (offset, message) in enumerate(entries):
            print(json.dumps({
                "type": "message", "id": f"{id_prefix}-{index}",
                "timestamp": (START + timedelta(seconds=offset)).isoformat(),
                "message": message,
            }), file=log)
    mtime = (START + timedelta(days=2)).timestamp()
    os.utime(path, (mtime, mtime))


class MeasurePollsTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def report(self, *options):
        return subprocess.check_output(
            [sys.executable, "-B", str(SCRIPT), str(self.root), "--since", *options],
            text=True,
        ).strip().splitlines()

    def test_counts_out_of_order_results_in_a_mixed_tool_batch(self):
        write_session(self.root / "mixed.jsonl", enumerate([
            assistant(PRIVATE_TEXT, call("call_shared|standalone")),
            result("call_shared|standalone", details={}),
            assistant(call("call_shared|empty"), call("poll", "pyrun_eval", code="time.sleep(1)"),
                      call("call_shared|text")),
            result("call_shared|text", content=[PRIVATE_TEXT], details={}),
            result("call_shared|empty"),
            result("poll", toolName="pyrun_eval", content=[PRIVATE_TEXT]),
        ]))

        self.assertEqual([" ".join(line.split()) for line in self.report("2026-12-28")], [
            f"{self.root}: 2 requests, 0.0M token equivalents",
            "with a poll: 1 requests, 0.0M (0.0 %), directly after another poll: 0, 0.0M",
            "nothing named 1 calls 0.0 h, median 3 s",
            "wait_agent standalone: 1 successful, 1 empty",
            "wait_agent multi-call: 2 successful, 1 empty",
        ])

    def test_counts_copied_waits_once_even_if_one_fork_has_no_result(self):
        request = assistant(call("shared"), call("original-only"), call("fork-only"))
        write_session(self.root / "original.jsonl", [
            (0, request), (1, result("shared")), (2, result("original-only")),
        ], id_prefix="copied")
        write_session(self.root / "fork.jsonl", [
            (0, request), (1, result("shared")), (3, result("fork-only", content=[PRIVATE_TEXT])),
        ], id_prefix="copied")

        lines = self.report("2026-12-28")
        self.assertEqual(lines[0], f"{self.root}: 1 requests, 0.0M token equivalents")
        self.assertEqual(lines[-1], "  wait_agent multi-call: 3 successful, 2 empty")

    def test_counts_distinct_requests_with_the_same_short_entry_id(self):
        for offset in (0, 1):
            write_session(self.root / f"session-{offset}.jsonl", [
                (offset, assistant(PRIVATE_TEXT)),
            ], id_prefix="short")

        self.assertEqual(self.report("2026-12-28")[0], f"{self.root}: 2 requests, 0.0M token equivalents")

    def test_rejects_unmatched_results_and_requires_an_exact_empty_payload(self):
        write_session(self.root / "one.jsonl", enumerate([
            assistant(call("null")), result("null", details=None),
            assistant(call("data")), result("data", details={"done": True}),
            assistant(call("null-content")), result("null-content", content=None),
            assistant(call("error")), result("error", isError=True),
            assistant(call("wrong-tool")), result("wrong-tool", toolName="list_agents"),
            assistant(call("not-a-wait", "list_agents")), result("not-a-wait"),
            assistant(call("call_prefix|expected")), result("call_prefix|other"),
            assistant(call("other-result")), result("other-call"),
        ]))
        write_session(self.root / "two.jsonl", enumerate([
            assistant(call("other-call")), result("other-result"),
        ]))

        self.assertEqual(self.report("2026-12-28")[-2:], [
            "  wait_agent standalone: 3 successful, 0 empty",
            "  wait_agent multi-call: 0 successful, 0 empty",
        ])

    def test_window_is_inclusive_at_since_and_exclusive_at_until_for_calls_and_results(self):
        write_session(self.root / "window.jsonl", [
            (-1, assistant(call("early"))),
            (0, result("early")),
            (0, assistant(call("at-start"))),
            (0, result("at-start")),
            (1, assistant(call("early-result"))),
            (-0.001, result("early-result")),
            (86398, assistant(call("before-end"))),
            (86399.999, result("before-end")),
            (86399, assistant(call("late-result"))),
            (86400, result("late-result")),
            (86400, assistant(call("at-end"))),
            (86400, result("at-end")),
        ])
        for since, until in [
            ("2026-12-28", "2026-12-29"),
            ("2026-12-27T19:00:00-05:00", "2026-12-29T00:00:00Z"),
        ]:
            with self.subTest(since=since, until=until):
                lines = self.report(since, "--until", until)
                self.assertEqual(lines[0], f"{self.root}: 4 requests, 0.0M token equivalents")
                self.assertEqual(lines[-2:], [
                    "  wait_agent standalone: 2 successful, 2 empty",
                    "  wait_agent multi-call: 0 successful, 0 empty",
                ])
