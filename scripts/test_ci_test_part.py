"""The eight CI parts together select every test target, and each test once."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

import ci_test_part

ROOT = Path(__file__).resolve().parent.parent


class CiTestPart(unittest.TestCase):
    def test_parts_cover_every_integration_test_in_both_halves(self):
        metadata = json.loads(
            subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT)
        )
        expected = sorted(
            {t["name"] for p in metadata["packages"] for t in p["targets"] if "test" in t["kind"]}
        )
        sizes = ci_test_part.integration_test_sizes(metadata)
        for half in (1, 2):
            selected = []
            for part in range(half + 2, ci_test_part.PARTS + 1, 2):
                arguments = ci_test_part.part_arguments(part, sizes)
                self.assertEqual(arguments[-2:], ["--partition", f"slice:{half}/2"])
                selected += arguments[1:-2:2]
            self.assertEqual(sorted(selected), expected)

    def test_first_group_runs_unit_tests(self):
        self.assertEqual(
            [ci_test_part.part_arguments(part, {}) for part in (1, 2)],
            [["--lib", "--bins", "--examples", "--partition", f"slice:{half}/2"] for half in (1, 2)],
        )

    def test_ci_command_runs_its_part_and_keeps_the_other_arguments(self):
        directory = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="ci-part-")))
        cargo = directory / "cargo"
        cargo.write_text(
            f"#!{sys.executable}\n"
            "import json, os, sys\n"
            "if sys.argv[1] == 'metadata': os.execv(os.environ['REAL_CARGO'], ['cargo', *sys.argv[1:]])\n"
            "print(json.dumps(sys.argv[1:]))\n"
        )
        cargo.chmod(0o755)
        environment = {
            **os.environ,
            "PATH": f"{directory}:{os.environ['PATH']}",
            "REAL_CARGO": shutil.which("cargo"),
            "TMPDIR": str(directory),
        }
        command = ["all", "--locked", "--no-fail-fast", "--partition", "slice:2/8"]
        output = subprocess.check_output([ROOT / "run-tests.sh", *command], env=environment, text=True)
        self.assertEqual(
            json.loads(output),
            ["nextest", "run", "--workspace", "--locked", "--no-fail-fast"]
            + ["--lib", "--bins", "--examples", "--partition", "slice:2/2"],
        )


if __name__ == "__main__":
    unittest.main()
