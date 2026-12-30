import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-tool-use.py")


def entry(timestamp, *calls):
    content = [{"type": "toolCall", "id": call_id, "name": name, "arguments": {"text": "PRIVATE"}}
               for call_id, name in calls]
    return json.dumps({"type": "message", "timestamp": timestamp,
                       "message": {"role": "assistant", "content": content}})


class MeasureToolUseTest(unittest.TestCase):
    def test_counts_calls_in_the_window_once_per_call_id(self):
        with tempfile.TemporaryDirectory() as root:
            Path(root, "a.jsonl").write_text("\n".join([
                entry("2026-12-27T23:59:59Z", ("old", "read")),
                entry("2026-12-28T00:00:00Z", ("1", "read"), ("2", "loop")),
                entry("2026-12-29T00:00:00Z", ("late", "read")),
            ]))
            Path(root, "b.jsonl").write_text(entry("2026-12-28T01:00:00Z", ("1", "read"), ("3", "read")))
            output = subprocess.run(
                [sys.executable, SCRIPT, root, "--since", "2026-12-28", "--until", "2026-12-29T00:00:00Z"],
                check=True, capture_output=True, text=True).stdout
        self.assertEqual(output, "calls sessions tool\n2 2 read\n1 1 loop\n")


if __name__ == "__main__":
    unittest.main()
