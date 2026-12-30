import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-child-cache.py")


def request(second, paid, cached, minute=0, prefix="a"):
    usage = {"input": paid, "cacheRead": cached, "cacheWrite": 0}
    message = {"role": "assistant", "model": "luna", "usage": usage, "requestPrefixHash": prefix}
    return {"type": "message", "timestamp": f"2026-12-30T10:{minute:02}:{second:02}Z", "message": message}


def write_session(path, *entries, child=True, created="2026-12-30T10:00:10Z"):
    basis = {"type": "custom", "customType": "system_prompt_basis", "data": {"childAgent": child}}
    header = {"type": "session", "timestamp": created}
    path.write_text("".join(json.dumps(entry) + "\n" for entry in (header, basis, *entries)))


class ChildCacheReport(unittest.TestCase):
    def test_counts_first_hits_and_later_losses_of_own_child_requests(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            copied = request(1, 90000, 0)
            write_session(root / "miss.jsonl", copied, request(11, 20000, 0), request(12, 1000, 20000), request(13, 22000, 0, minute=40, prefix="b"))
            compaction = {"type": "compaction", "timestamp": "2026-12-30T10:00:12Z"}
            write_session(root / "hit.jsonl", request(11, 2000, 18000), compaction, request(13, 9000, 0))
            write_session(root / "main.jsonl", request(11, 50000, 0), child=False)
            write_session(root / "old.jsonl", request(11, 50000, 0), created="2026-12-29T10:00:00Z")
            report = subprocess.run(
                [sys.executable, "-B", str(SCRIPT), str(root), "--since", "2026-12-30", "--losses"],
                capture_output=True, text=True, check=True,
            ).stdout.splitlines()
        self.assertEqual(report[0], "model sessions first_hits first_paid later losses changed lost compacted compacted_paid paid")
        self.assertEqual(report[1:], [
            "luna 2 1 22000 2 1 1 21000 1 9000 54000",
            "",
            "model wait later losses lost",
            "luna <1m 1 0 0",
            "luna 30-60m 1 1 21000",
            "",
            "time losses sessions lost",
            "12-30T10:40 1 1 21000",
            "",
            "request_start model held_before cached paid",
            "2026-12-30T10:40:13.000Z luna 21000 0 22000",
        ])


if __name__ == "__main__":
    unittest.main()
