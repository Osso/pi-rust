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


def write_session(path, *entries, session_id, parent=None, day=DAY):
    header = {"type": "session", "id": session_id, "timestamp": f"{day}T00:00:00Z"}
    if parent is not None:
        header["parentSession"] = str(parent)
    with path.open("w", encoding="utf-8") as lines:
        for entry in (header, *entries):
            print(json.dumps(entry), file=lines)


def message(role, **fields):
    return {"type": "message", "message": {"role": role, **fields}}


def result(tool, agent, kind, text):
    return message(
        "toolResult", toolName=tool, isError=False,
        details={"agent": {"id": agent, "agentType": kind}},
        content=[{"type": "text", "text": text}],
    )


def assignment(agent, session_id):
    return {"type": "custom", "customType": "child_assignment", "data": {"agentId": agent, "sessionId": session_id}}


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
                project / 'earlier.jsonl', message('assistant', model='earlier', content=[]),
                session_id='earlier', parent=original, day='2026-12-28',
            )
            output = subprocess.check_output(
                [sys.executable, "-B", str(SCRIPT), str(project), str(archive), "--since", DAY], text=True,
            )

        header, *rows = output.splitlines()
        self.assertEqual(header, "agents spawned first requests Mtokens start-median last-start-day last-spawn-day folder type model")
        self.assertCountEqual(rows, [
            f"1 1 1 1 0.0 10000 {DAY} {DAY} project explore model",
            f"1 0 0 1 0.0 10000 {DAY} - project pi_refresh_probe model",
            f"1 0 0 1 0.0 10000 {DAY} - project ? model",
        ])
