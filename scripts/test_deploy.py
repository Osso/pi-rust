import filecmp
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class DeployTest(unittest.TestCase):
    def test_mac_replaces_the_launchd_target_without_changing_the_link(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            prefix = Path(tmp) / "private prefix"
            target = prefix / "share/pi/pi"
            target.parent.mkdir(parents=True)
            target.write_bytes(b"previous pi")
            link = prefix / "bin/pi"
            link.parent.mkdir()
            link.symlink_to("../share/pi/pi")
            original_link = link.lstat().st_ino
            for name, body in [("uname", "echo Darwin"), ("cargo", "exit 0")]:
                program = Path(tmp) / name
                program.write_text(f"#!/bin/sh\n{body}\n")
                program.chmod(0o755)
            script = Path(tmp) / "deploy.sh"
            script.write_bytes((ROOT / "deploy.sh").read_bytes())
            script.chmod(0o755)
            built = Path(tmp) / "target/release/pi"
            built.parent.mkdir(parents=True)
            built.write_bytes(b"new pi")
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"])
            with target.open("rb") as running:
                subprocess.run([script, prefix], env=env, check=True)
                self.assertEqual(running.read(), b"previous pi")
            self.assertEqual(link.lstat().st_ino, original_link)
            self.assertEqual(link.read_bytes(), b"new pi")
            self.assertTrue(os.access(link, os.X_OK))
            self.assertEqual(list(target.parent.iterdir()), [target])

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
