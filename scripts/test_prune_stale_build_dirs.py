"""Prune only superseded versions of one cargo unit, never other units of the crate."""

import importlib.util
import json
import os
from pathlib import Path
import tempfile
import time
import unittest

SPEC = importlib.util.spec_from_file_location("prune", Path(__file__).with_name("prune-stale-build-dirs.py"))
prune = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(prune)


def make_unit(build: Path, crate: str, hash_: str, fingerprint: str, age_hours: float, **metadata) -> Path:
    directory = build / crate / hash_
    (directory / "fingerprint").mkdir(parents=True)
    (directory / "out").mkdir()
    unit = {
        "path": 1116993682090705338,
        "target": 9442126953582868550,
        "profile": 16880194347855422523,
        "features": '["full", "visit"]',
        "compile_kind": 0,
        "rustflags": [],
    }
    (directory / "fingerprint" / fingerprint).write_text(json.dumps(unit | metadata))
    (directory / "out" / "binary").write_bytes(b"x" * 10)
    stamp = time.time() - age_hours * 3600
    for path in [*directory.rglob("*"), directory]:
        os.utime(path, (stamp, stamp))
    return directory


class PruneBuildDir(unittest.TestCase):
    def test_keeps_distinct_build_variants_with_the_same_fingerprint_filename(self):
        with tempfile.TemporaryDirectory() as root:
            build = Path(root)
            variants = [
                {"path": 3368678581852073776},
                {"features": '["full", "visit", "visit-mut"]'},
                {"profile": 8803},
                {"target": 11103975901103234717},
                {"compile_kind": 1},
                {"rustflags": ["-C", "target-cpu=native"]},
            ]
            active = [
                make_unit(build, "syn", f"{i:016x}", "lib-syn.json", 3, **fields)
                for i, fields in enumerate(variants)
            ]
            make_unit(build, "syn", "a" * 16, "lib-syn.json", 4, deps=[[42, "quote", False, 10]])
            current = make_unit(build, "syn", "b" * 16, "lib-syn.json", 0, deps=[[42, "quote", False, 11]])
            prune.prune_build_dir(build, time.time() - 3600)
            self.assertCountEqual((build / "syn").iterdir(), [*active, current])

    def test_keeps_all_newest_when_mtimes_tie(self):
        with tempfile.TemporaryDirectory() as root:
            build = Path(root)
            tied = [make_unit(build, "syn", c * 16, "lib-syn.json", 3) for c in "ab"]
            older = make_unit(build, "syn", "c" * 16, "lib-syn.json", 5)
            stamp = tied[0].stat().st_mtime
            for directory in tied:
                for path in [*directory.rglob("*"), directory]:
                    os.utime(path, (stamp, stamp))
            removed = sum(p.stat().st_size for p in older.rglob("*") if p.is_file())
            self.assertEqual(prune.prune_build_dir(build, time.time() - 3600), removed)
            self.assertCountEqual((build / "syn").iterdir(), tied)

    def test_keeps_build_script_outputs_without_unit_identity(self):
        with tempfile.TemporaryDirectory() as root:
            build = Path(root)
            name = "run-build-script-build-script-build.json"
            for digit in "ab":
                make_unit(build, "bindgen", digit * 16, name, 3, target=0, path=0, profile=0, features="")
            self.assertEqual(prune.prune_build_dir(build, time.time() - 3600), 0)
            self.assertEqual(len(list((build / "bindgen").iterdir())), 2)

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
