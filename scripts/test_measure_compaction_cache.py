from datetime import datetime
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-compaction-cache.py")
DAY = "2026-12-29"
SINCE = f"{DAY}T00:00:00Z"
SESSION = "12345678-1234-4234-8234-123456789abc"


def request(input_tokens=0, read=0, written=0):
    return {
        "type": "message",
        "message": {
            "role": "assistant",
            "model": "astra",
            "usage": {"input": input_tokens, "cacheRead": read, "cacheWrite": written},
        },
    }


def write_session(path, entries, modified):
    path.parent.mkdir(parents=True)
    with path.open("w", encoding="utf-8") as lines:
        for time, entry in entries:
            print(json.dumps(dict(entry, timestamp=f"{DAY}T{time}Z")), file=lines)
    mtime = datetime.fromisoformat(f"{DAY}T{modified}+00:00").timestamp()
    os.utime(path, (mtime, mtime))


class CompactionCacheReportTest(unittest.TestCase):
    def test_reports_first_input_only_request_from_newest_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            live, moved = root / "sessions", root / ".pi-move-old"
            write_session(live / "project" / f"{DAY}T14-00-00-000Z_{SESSION}.jsonl", [
                ("14:00:00", request(read=204782)),
                ("15:33:51", {"type": "compaction"}),
                ("15:34:11", request(input_tokens=1247, read=42510)),
            ], modified="15:35:00")
            write_session(moved / "archive" / f"{SESSION}.jsonl", [
                ("14:00:00", request(read=204782)),
                ("15:30:02", request(input_tokens=42000)),
                ("15:33:32", request()),
                ("15:33:51", {"type": "compaction"}),
                ("15:34:01", request()),
                ("15:34:02", request(input_tokens=42513)),
                ("15:34:11", request(input_tokens=1247, read=42510)),
                ("15:34:15", {"type": "compaction"}),
                ("15:34:20", request(read=41000, written=1000)),
            ], modified="15:36:00")
            output = subprocess.check_output(
                [sys.executable, "-B", str(SCRIPT), str(moved), str(live), "--since", SINCE],
                text=True,
            )

        self.assertEqual(output.splitlines(), [
            "time session model gap_minutes read written state input",
            f"{DAY}T15:34:02Z {SESSION} astra 4 0 0 clean 42513",
            f"{DAY}T15:34:20Z {SESSION} astra 0 41000 1000 clean 0",
        ])
