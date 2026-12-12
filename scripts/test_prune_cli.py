"""Check cache cleanup reporting against disposable Cargo directories."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from test_prune_stale_build_dirs import make_unit

SCRIPT = Path(__file__).with_name("prune-stale-build-dirs.py")


class PruneCli(unittest.TestCase):
    def setUp(self):
        self.target = Path(self.enterContext(tempfile.TemporaryDirectory()))
        build = self.target / "debug/build"
        self.old = make_unit(build, "demo", "a" * 16, "lib-demo.json", 3)
        self.current = make_unit(build, "demo", "b" * 16, "lib-demo.json", 0)

    def run_pruner(self):
        return subprocess.run(
            [sys.executable, SCRIPT, self.target], capture_output=True, text=True, timeout=10
        )

    def test_reports_apparent_size_not_reclaimed_space(self):
        payload = self.old / "out/binary"
        stamp = payload.stat().st_mtime_ns
        os.truncate(payload, 128 * 2**20)
        os.utime(payload, ns=(stamp, stamp))
        result = self.run_pruner()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("removed 0.1 GiB (apparent size); / has ", result.stdout)
        self.assertFalse(self.old.exists())
        self.assertTrue(self.current.exists())

    def assert_permission_failure(self, directory, mode):
        if os.geteuid() == 0:
            self.skipTest("root can read and delete protected fixtures")
        directory.chmod(mode)
        try:
            result = self.run_pruner()
        finally:
            directory.chmod(0o755)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(str(directory), result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertTrue((self.old / "out/binary").is_file())
        self.assertTrue(self.current.exists())

    def test_fails_before_pruning_if_new_build_cannot_be_traversed(self):
        self.assert_permission_failure(self.current / "out", 0o000)

    def test_fails_on_unreadable_fingerprints(self):
        self.assert_permission_failure(self.current / "fingerprint", 0o000)

    def test_fails_on_undeletable_output(self):
        self.assert_permission_failure(self.old / "out", 0o555)


if __name__ == "__main__":
    unittest.main()
