import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("push_ci.py")
SHA = "a" * 40
GIT = """#!/bin/sh
echo "git $*" >> "$CALLS"
[ "$1" = rev-parse ] && echo {sha}
[ "$1" = push ] && [ -n "$PUSH_FAILS" ] && { echo rejected >&2; exit 1; }
exit 0
""".replace("{sha}", SHA)
# The first list call finds no run yet, as directly after a push.
GITHUB = """#!/bin/sh
echo "github $*" >> "$CALLS"
case "$2" in
  list) [ "$(grep -c 'run list' "$CALLS")" -gt 1 ] && echo "53190000001  in_progress  -  CI"; exit 0 ;;
  view) printf 'Run: CI (#53190000001)\\nStatus: completed  Conclusion: %s\\n\\nJob  Status  Conclusion\\n' "$CONCLUSION"
        printf 'lint        completed    success      1m22s\\ntest (4)    completed    %s      3m36s\\n' "$CONCLUSION" ;;
  logs) printf '2027-01-01T19:42:13.17Z  PASS raw_theme_error::case\\n2027-01-01T19:42:13.18Z test part::case ... FAILED\\n' ;;
esac
"""


class PushCiTest(unittest.TestCase):
    def run_script(self, *args, **environment):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        for name, text in (("git", GIT), ("github", GITHUB)):
            (root / name).write_text(text)
            (root / name).chmod(0o755)
        calls = root / "calls"
        calls.touch()
        env = {**os.environ, "PATH": f"{root}:{os.environ['PATH']}", "CALLS": str(calls), "TMPDIR": temp.name}
        env.update(environment)
        command = [sys.executable, str(SCRIPT), "--interval", "0.01", *args]
        result = subprocess.run(command, capture_output=True, text=True, env=env, timeout=30)
        return result, calls.read_text()

    def test_pushes_and_waits_for_the_run_of_the_commit(self):
        result, calls = self.run_script(CONCLUSION="success")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"{SHA} CI 53190000001: success\n")
        self.assertIn(f"git push -q origin {SHA}:refs/heads/master", calls)
        self.assertIn(f"--sha {SHA}", calls)

    def test_prints_only_the_error_lines_of_failed_jobs(self):
        result, calls = self.run_script("--no-push", CONCLUSION="failure")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("## test (4): 1 error lines", result.stdout)
        self.assertIn("\ntest part::case ... FAILED\n", result.stdout)
        self.assertNotIn("PASS", result.stdout)
        self.assertNotIn("git push", calls)
        self.assertNotIn("--job lint", calls)

    def test_a_refused_push_does_not_wait(self):
        result, calls = self.run_script(CONCLUSION="success", PUSH_FAILS="1")
        self.assertEqual(result.returncode, 2)
        self.assertIn("rejected", result.stderr)
        self.assertNotIn("github", calls)

    def test_no_result_in_time_is_not_a_pass(self):
        result, _ = self.run_script("--timeout", "0", CONCLUSION="success")
        self.assertEqual(result.returncode, 2)
        self.assertIn("No CI result", result.stderr)


if __name__ == "__main__":
    unittest.main()
