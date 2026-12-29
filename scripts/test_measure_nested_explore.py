import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-nested-explore.py")
DAY = "2026-12-29"
PARENT_ID = "01a28a75-50a2-7982-a9f3-b64623353831"


def write_session(path, *entries, session_id, parent=None, timestamp=f"{DAY}T00:00:00Z"):
    header = {"type": "session", "id": session_id, "timestamp": timestamp}
    if parent is not None:
        header["parentSession"] = str(parent)
    with path.open("w", encoding="utf-8") as lines:
        for entry in (header, *entries):
            print(json.dumps(entry), file=lines)


def message(role, *, timestamp=None, **fields):
    entry = {"type": "message", "message": {"role": role, **fields}}
    if timestamp is not None:
        entry["timestamp"] = timestamp
    return entry


def result(tool, agent, kind, text):
    return message(
        "toolResult", toolName=tool, isError=False,
        details={"agent": {"id": agent, "agentType": kind}},
        content=[{"type": "text", "text": text}],
    )


def assignment(agent, session_id):
    return {"type": "custom", "customType": "child_assignment", "data": {"agentId": agent, "sessionId": session_id}}


def run_report(*args, check=True):
    return subprocess.run(
        [sys.executable, "-B", str(SCRIPT), *args],
        capture_output=True,
        text=True,
        check=check,
    )


class NestedExploreReport(unittest.TestCase):
    def test_uses_structured_results_from_newest_moved_parent(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            project, archive = root / "project", root / "archive"
            project.mkdir()
            archive.mkdir()
            original = f"2026-12-29T00-00-00-000Z_{PARENT_ID}.jsonl"
            stale, moved = archive / original, project / f"{PARENT_ID.upper()}.jsonl"
            write_session(
                stale,
                result("spawn_agent", "agent_9999", "stale", "Spawned old (agent_9999) [type: stale]"),
                session_id=PARENT_ID,
            )
            write_session(
                moved,
                result("spawn_agent", "agent_2688", "explore", "Spawned explorer (agent_2688)"),
                result("spawn_agent", "agent_2948", "implement", "Spawned original (agent_2948)"),
                result("attach_session_agent", "agent_2949", "pi_refresh_probe", "Attached probe (agent_2949)"),
                message("user", content=[{"type": "text", "text": "Quoted (agent_9999) [type: fake]"}]),
                session_id=PARENT_ID,
            )
            os.utime(stale, (10, 10))
            os.utime(moved, (20, 20))

            for number, agents in enumerate((("agent_2688",), ("agent_2948", "agent_2949"), ("agent_9999",)), 1):
                session_id = f"00000000-0000-4000-8000-{number:012d}"
                calls = [{"type": "toolCall", "name": "spawn_agent"}] if number == 1 else []
                write_session(
                    project / f"{session_id}.jsonl",
                    *(assignment(agent, session_id) for agent in agents),
                    message("assistant", model="model", usage={"input": 10000}, content=calls),
                    session_id=session_id,
                    parent=root / "old-project" / original,
                )
            write_session(
                project / "earlier.jsonl",
                message("assistant", model="earlier", content=[]),
                session_id="earlier",
                parent=original,
                timestamp="2026-12-28T00:00:00Z",
            )
            output = run_report(project, archive, "--since", DAY).stdout

        header, *rows = output.splitlines()
        self.assertEqual(header, "agents spawned first requests Mtokens start-median last-start-day last-spawn-day folder type model")
        self.assertCountEqual(rows, [
            f"1 1 1 1 0.0 10000 {DAY} {DAY} project explore model",
            f"1 0 0 1 0.0 10000 {DAY} - project pi_refresh_probe model",
            f"1 0 0 1 0.0 10000 {DAY} - project ? model",
        ])

    def test_adjacent_windows_filter_child_starts_without_trimming_metrics(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "project"
            root.mkdir()
            start = f"{DAY}T19:40:13Z"
            split = f"{DAY}T14:40:13.500-05:00"
            end = f"{DAY}T19:40:14Z"
            write_session(
                root / "old.jsonl",
                {"type": "message", "message": "invalid body must not be read"},
                session_id="old",
                parent=PARENT_ID,
                timestamp=f"{DAY}T19:40:12.999999Z",
            )
            write_session(
                root / "first.jsonl",
                message("assistant", timestamp=start, model="first", usage={"input": 500000}),
                message(
                    "assistant",
                    timestamp=end,
                    model="first",
                    usage={"cacheRead": 700000},
                    content=[{"type": "toolCall", "name": "spawn_agent"}],
                ),
                session_id="first",
                parent=PARENT_ID,
                timestamp=start,
            )
            for model, timestamp in (
                ("before-split", f"{DAY}T19:40:13.499999Z"),
                ("at-split", f"{DAY}T19:40:13.500Z"),
                ("at-end", end),
            ):
                write_session(
                    root / f"{model}.jsonl",
                    message("assistant", model=model),
                    session_id=model,
                    parent=PARENT_ID,
                    timestamp=timestamp,
                )

            first = run_report(root, "--since", start, "--until", split).stdout
            second = run_report(root, "--since", split, "--until", end).stdout

        self.assertCountEqual(
            first.splitlines()[1:],
            [
                f"1 1 1 2 1.2 500000 {DAY} {DAY} project ? first",
                f"1 0 0 1 0.0 0 {DAY} - project ? before-split",
            ],
        )
        self.assertEqual(
            second.splitlines()[1:], [f"1 0 0 1 0.0 0 {DAY} - project ? at-split"]
        )

    def test_date_bounds_are_midnight_utc(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "project"
            root.mkdir()
            previous_day = "2026-12-28"
            for day in (previous_day, DAY):
                write_session(
                    root / f"{day}.jsonl",
                    message("assistant", model=day),
                    session_id=day,
                    parent=PARENT_ID,
                    timestamp=f"{day}T19:00:00-05:00",
                )

            output = run_report(root, "--since", DAY, "--until", "2026-12-30").stdout

        self.assertEqual(
            output.splitlines()[1:],
            [f"1 0 0 1 0.0 0 {previous_day} - project ? {previous_day}"],
        )

    def test_rejects_invalid_window_bounds(self):
        with tempfile.TemporaryDirectory() as directory:
            for option in ("--since", "--until"):
                with self.subTest(option=option):
                    bad_time = f"{DAY}T19:40:invalidZ"
                    result = run_report(directory, option, bad_time, check=False)
                    self.assertEqual(result.returncode, 2)
                    self.assertEqual(result.stdout, "")
                    self.assertIn(f"argument {option}:", result.stderr)
                    self.assertIn(bad_time, result.stderr)
