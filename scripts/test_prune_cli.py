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
        self.current = make_unit(build, "demo", "b" * 16, "lib-demo.json", 2)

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

    def test_fails_without_deleting_when_stale_build_cannot_be_renamed(self):
        if os.geteuid() == 0:
            self.skipTest("root can rename inside read-only directories")
        crate = self.old.parent
        crate.chmod(0o555)
        try:
            result = self.run_pruner()
        finally:
            crate.chmod(0o755)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("cache cleanup failed", result.stderr)
        self.assertEqual((self.old / "out/binary").read_bytes(), b"x" * 10)
        self.assertTrue((self.old / "fingerprint/lib-demo.json").is_file())
        self.assertTrue((self.current / "out/binary").is_file())
        self.assertTrue((self.current / "fingerprint/lib-demo.json").is_file())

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

    def test_partial_removal_cannot_replace_a_good_build_on_retry(self):
        if os.geteuid() == 0:
            self.skipTest("root can delete protected fixtures")
        # Removing this entry makes the old directory look newer than the intact build.
        stamp = self.old.stat().st_mtime_ns
        dependency = self.old / "dep-info"
        dependency.touch()
        for path in (dependency, self.old):
            os.utime(path, ns=(stamp, stamp))
        (self.old / "fingerprint").chmod(0o555)
        failed = self.run_pruner()
        self.assertNotEqual(failed.returncode, 0, failed.stdout)
        self.assertEqual(failed.stdout, "")
        [leftover] = [p for p in self.current.parent.iterdir() if p != self.current]
        self.assertIn(str(leftover), failed.stderr)
        (leftover / "fingerprint").chmod(0o755)
        retry = self.run_pruner()
        self.assertEqual(retry.returncode, 0, retry.stderr)
        self.assertTrue((self.current / "out/binary").exists(), "retry removed the good build")
        self.assertFalse(self.old.exists())
        self.assertTrue((leftover / "fingerprint/lib-demo.json").exists())


if __name__ == "__main__":
    unittest.main()
