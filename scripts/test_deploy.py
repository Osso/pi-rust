import filecmp
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class DeployTest(unittest.TestCase):
    def test_replaces_only_pi_rust(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            prefix = Path(tmp) / "private prefix"
            bindir = prefix / "bin"
            bindir.mkdir(parents=True)
            default = bindir / "pi"
            default.write_bytes(b"default pi")
            installed = bindir / "pi-rust"
            installed.symlink_to(default)
            with default.open("rb") as original:
                subprocess.run([ROOT / "deploy.sh", prefix], cwd=tmp, check=True)
                self.assertTrue(os.path.samefile(original.fileno(), default))
                self.assertEqual(original.read(), b"default pi")
            compatible = prefix / "libexec/pi-rust/pi"
            self.assertTrue(compatible.samefile(installed))
            self.assertFalse(installed.is_symlink())
            self.assertTrue(os.access(installed, os.X_OK))
            self.assertEqual(set(bindir.iterdir()), {installed, default})
            with installed.open("rb") as before:
                subprocess.run([ROOT / "deploy.sh", prefix], cwd=tmp, check=True)
                self.assertFalse(os.path.samefile(before.fileno(), installed))
            self.assertTrue(filecmp.cmp(installed, ROOT / "target/release/pi", shallow=False))


if __name__ == "__main__":
    unittest.main()
