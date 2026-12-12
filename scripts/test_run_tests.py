"""run-tests.sh defaults to all, prunes only stale pi-test-* state, and forwards cargo argv/status."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent
RUN_TESTS = ROOT / "run-tests.sh"
DEFAULT_ARGV = ["nextest", "run", "--workspace", "--all-targets"]


class RunTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="run-tests-")))
        self.tmpdir = root / "tmpdir"
        self.tmpdir.mkdir()
        self.stale_matching = self.make_state_dir("pi-test-stale", days=2)
        self.recent_matching = self.make_state_dir("pi-test-recent", days=0)
        self.stale_unrelated = self.make_state_dir("unrelated-stale", days=2)

        # PATH holds only the fake cargo plus the external tools run-tests.sh
        # needs, so a real cargo cannot be invoked.
        self.bin = root / "bin"
        self.bin.mkdir()
        for tool in ("bash", "dirname", "fd", "rm"):
            source = shutil.which(tool)
            self.assertIsNotNone(source, f"{tool} is required")
            (self.bin / tool).symlink_to(source)
        cargo = self.bin / "cargo"
        cargo.write_text(
            f"#!{sys.executable}\n"
            "import json, os, sys\n"
            "print(json.dumps(sys.argv[1:]), flush=True)\n"
            "raise SystemExit(int(os.environ.get('FAKE_CARGO_EXIT', '0')))\n"
        )
        cargo.chmod(0o755)

    def make_state_dir(self, name, days):
        directory = self.tmpdir / name
        directory.mkdir()
        if days:
            stamp = time.time() - days * 86400
            os.utime(directory, (stamp, stamp))
        return directory

    def assert_run(self, args, forwarded=(), *, status=0, proof=None):
        env = {
            "TMPDIR": str(self.tmpdir),
            "PATH": str(self.bin),
            "FAKE_CARGO_EXIT": str(status),
        }
        if proof:
            env["PI_TEST_SANDBOX_DIR"] = str(proof)
        result = subprocess.run(
            [str(RUN_TESTS), *args],
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        self.assertEqual(json.loads(result.stdout), [*DEFAULT_ARGV, *forwarded])
        if proof is None:
            self.assertFalse(self.stale_matching.exists(), "automatic run kept stale test state")
        self.assertTrue(self.recent_matching.is_dir(), "recent pi-test-* state stays")
        self.assertTrue(self.stale_unrelated.is_dir(), "stale unrelated state stays")

    def test_no_args_defaults_to_all(self):
        self.assert_run([])

    def test_explicit_all_runs_all(self):
        self.assert_run(["all"])

    def test_explicit_proof_run_preserves_old_logs(self):
        proof = self.tmpdir / "pi-test-proof"
        proof.mkdir()
        log = proof / "output.log"
        log.write_text("retain this proof")
        stamp = time.time() - 2 * 86400
        os.utime(proof, (stamp, stamp))
        self.assert_run(["all"], proof=proof)
        self.assertEqual(log.read_text(), "retain this proof")
        self.assertTrue(self.stale_matching.is_dir(), "explicit proof run pruned other state")

    def test_explicit_all_forwards_args_and_status(self):
        forwarded = ["--no-fail-fast", "path with space"]
        self.assert_run(["all", *forwarded], forwarded, status=7)


if __name__ == "__main__":
    unittest.main()
