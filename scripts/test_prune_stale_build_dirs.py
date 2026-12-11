"""Prune only superseded versions of one cargo unit, never other units of the crate."""

import importlib.util
import os
from pathlib import Path
import tempfile
import time
import unittest

SPEC = importlib.util.spec_from_file_location("prune", Path(__file__).with_name("prune-stale-build-dirs.py"))
prune = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(prune)


def make_unit(build: Path, crate: str, hash_: str, fingerprint: str, age_hours: float) -> Path:
    directory = build / crate / hash_
    (directory / "fingerprint").mkdir(parents=True)
    (directory / "out").mkdir()
    (directory / "fingerprint" / fingerprint).write_text("{}")
    (directory / "out" / "binary").write_bytes(b"x" * 10)
    stamp = time.time() - age_hours * 3600
    for path in [*directory.rglob("*"), directory]:
        os.utime(path, (stamp, stamp))
    return directory


class PruneBuildDir(unittest.TestCase):
    def test_keeps_old_test_binaries_of_a_crate_whose_lib_was_rebuilt(self):
        with tempfile.TemporaryDirectory() as root:
            build = Path(root)
            old_lib = make_unit(build, "pi-js-compat", "0" * 16, "lib-pi_js_compat.json", 5)
            new_lib = make_unit(build, "pi-js-compat", "1" * 16, "lib-pi_js_compat.json", 0)
            suite = make_unit(build, "pi-js-compat", "2" * 16, "test-integration-test-suite_core.json", 5)
            old_suite = make_unit(build, "pi-js-compat", "3" * 16, "test-integration-test-suite_core.json", 6)
            freed = prune.prune_build_dir(build, time.time() - 3600)
            self.assertFalse(old_lib.exists(), "a superseded lib version is pruned")
            self.assertFalse(old_suite.exists(), "a superseded test binary version is pruned")
            self.assertTrue(new_lib.exists())
            self.assertTrue(suite.exists(), "the newest test binary is a different unit and stays")
            self.assertGreater(freed, 0)

    def test_keeps_a_recent_superseded_version_and_dirs_without_fingerprint(self):
        with tempfile.TemporaryDirectory() as root:
            build = Path(root)
            recent = make_unit(build, "pi-tui", "4" * 16, "lib-pi_tui.json", 0.2)
            make_unit(build, "pi-tui", "5" * 16, "lib-pi_tui.json", 0)
            bare = build / "pi-tui" / ("6" * 16)
            bare.mkdir()
            prune.prune_build_dir(build, time.time() - 3600)
            self.assertTrue(recent.exists(), "a version touched within the idle window stays")
            self.assertTrue(bare.exists(), "a dir without a fingerprint stays")


if __name__ == "__main__":
    unittest.main()
